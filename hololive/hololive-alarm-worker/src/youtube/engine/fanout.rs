use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use hololive_shared::contracts::alarm::AlarmKind;
use hololive_shared::contracts::youtube::Video;
use hololive_shared::kakaoroom::RoomLister;
use hololive_shared::mekparkhost;
use time::OffsetDateTime;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::Engine;
use super::metrics::{Enqueue, Suppression};
use crate::kv::Kv;
use crate::youtube::payload::{LiveCatchup, MarkerVerdict, marker_verdict};
use crate::youtube::store::{ApplyOutcome, Audience, FanoutTargets, Outbox};

const LOOKUP_FAILED: &str = "subscriber lookup failed";
const PAUSED_LOOKUP_FAILED: &str = "paused room lookup failed";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Target {
    key: String,
    alarm: AlarmKind,
}

#[derive(Clone, Debug)]
struct Hosts {
    unit_matched: bool,
    ids: Vec<String>,
}

#[derive(Clone, Debug)]
struct Lookup {
    target: Target,
    outbox: Outbox,
    members: Option<Hosts>,
}

#[derive(Clone, Copy)]
struct Marker<'a> {
    room: &'a str,
    channel_id: &'a str,
    video_id: &'a str,
}

type Rooms = HashMap<Target, Vec<String>>;

fn lookup(outbox: &Outbox) -> Result<Lookup, String> {
    let alarm = outbox.kind.alarm_kind();
    if !mekparkhost::supports_hosts(&outbox.channel_id) {
        return Ok(Lookup {
            target: Target {
                key: outbox.channel_id.clone(),
                alarm,
            },
            outbox: outbox.clone(),
            members: None,
        });
    }
    let video = serde_json::from_str::<Option<Video>>(&outbox.payload)
        .map_err(|error| format!("decode member subscription title: {error}"))?
        .ok_or_else(|| "member subscription payload must be an object".to_owned())?;
    let identity = mekparkhost::identify(&outbox.channel_id, &video.fields.title);
    let hosts: Vec<String> = identity
        .hosts
        .iter()
        .map(|host| host.id.to_owned())
        .collect();
    Ok(Lookup {
        target: Target {
            key: format!("{}|{}", outbox.channel_id, hosts.join(",")),
            alarm,
        },
        outbox: outbox.clone(),
        members: Some(Hosts {
            unit_matched: identity.unit.is_some(),
            ids: hosts,
        }),
    })
}

fn lookups(outboxes: &[Outbox]) -> Vec<Lookup> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for outbox in outboxes {
        match lookup(outbox) {
            Ok(entry) => {
                if seen.insert(entry.target.clone()) {
                    found.push(entry);
                }
            }
            Err(error) => tracing::warn!(
                outbox_id = outbox.id,
                %error,
                "Failed to read member subscription title"
            ),
        }
    }
    found
}

fn target_of(outbox: &Outbox) -> Option<Target> {
    lookup(outbox).ok().map(|entry| entry.target)
}

impl<K: Kv, L: RoomLister + 'static> Engine<K, L> {
    pub(super) async fn materialize(&self, outboxes: &[Outbox]) {
        let started = Instant::now();
        let rooms = self.subscribers(outboxes).await;
        let mut stats = Enqueue::default();
        for outbox in outboxes {
            stats.add(self.materialize_one(outbox, &rooms).await);
        }
        let metrics = &self.inner.metrics;
        metrics.enqueue_duration(started.elapsed());
        metrics.enqueue(outboxes.len(), stats);
        tracing::info!(
            outbox_claimed = outboxes.len(),
            outbox_enqueued = stats.enqueued,
            outbox_no_subscribers = stats.no_subscribers,
            subscriber_lookup_failures = stats.lookup_failures,
            enqueue_failures = stats.insert_failures,
            target_rooms = stats.target_rooms,
            paused_rooms_skipped = stats.paused_rooms,
            "Outbox per-room enqueue completed"
        );
    }

    async fn subscribers(&self, outboxes: &[Outbox]) -> Rooms {
        let slots = Arc::new(Semaphore::new(self.inner.config.lookup_parallelism));
        let mut tasks = JoinSet::new();
        for entry in lookups(outboxes) {
            let engine = self.clone();
            let slots = Arc::clone(&slots);
            tasks.spawn(async move {
                let _slot = slots.acquire_owned().await;
                let rooms = engine.subscriber_rooms(&entry).await;
                (entry.target, rooms)
            });
        }
        let mut rooms = Rooms::new();
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok((target, Some(found))) => {
                    rooms.insert(target, found);
                }
                Ok((_, None)) => {}
                Err(error) => tracing::warn!(%error, "Subscriber room lookup worker failed"),
            }
        }
        rooms
    }

    async fn subscriber_rooms(&self, entry: &Lookup) -> Option<Vec<String>> {
        let audience =
            entry
                .members
                .as_ref()
                .map_or(Audience::Channel, |hosts| Audience::Members {
                    unit_matched: hosts.unit_matched,
                    hosts: &hosts.ids,
                });
        let outbox = &entry.outbox;
        match self
            .inner
            .store
            .subscriber_rooms(&outbox.channel_id, outbox.kind, audience)
            .await
        {
            Ok(rooms) => Some(rooms),
            Err(error) => {
                tracing::warn!(
                    channel_id = %outbox.channel_id,
                    alarm_type = outbox.kind.alarm_kind().label(),
                    %error,
                    "Failed to get subscribers for channel"
                );
                None
            }
        }
    }

    async fn materialize_one(&self, outbox: &Outbox, rooms: &Rooms) -> Enqueue {
        let Some(rooms) = target_of(outbox).and_then(|target| rooms.get(&target)) else {
            return self.fanout_failure(outbox, LOOKUP_FAILED).await;
        };
        let suppressed = self.suppressed(outbox, rooms).await;
        let candidates: Vec<String> = rooms
            .iter()
            .filter(|room| !suppressed.contains(*room))
            .cloned()
            .collect();
        let paused = match self.inner.store.paused_rooms(&candidates).await {
            Ok(paused) => paused,
            Err(error) => {
                tracing::warn!(outbox_id = outbox.id, %error, "Failed to load paused kakao rooms for outbox fanout");
                return self.fanout_failure(outbox, PAUSED_LOOKUP_FAILED).await;
            }
        };
        let total = candidates.len();
        let active: Vec<String> = candidates
            .into_iter()
            .filter(|room| !paused.contains(room))
            .collect();
        let paused = total - active.len();
        self.apply_fanout(outbox, active, paused).await
    }

    async fn apply_fanout(&self, outbox: &Outbox, rooms: Vec<String>, paused: usize) -> Enqueue {
        let target_room_count = rooms.len();
        let targets = FanoutTargets {
            rooms,
            suppressed: HashSet::new(),
        };
        let report = self.inner.store.materialize_fanout(outbox, &targets).await;
        let metrics = &self.inner.metrics;
        match report {
            Ok(report) if report.result.outcome == ApplyOutcome::Applied => {
                metrics.fanout(Ok(&report.result));
                if report.no_targets {
                    Enqueue {
                        no_subscribers: 1,
                        paused_rooms: paused,
                        ..Enqueue::default()
                    }
                } else {
                    Enqueue {
                        enqueued: 1,
                        target_rooms: report.delivery_count,
                        paused_rooms: paused,
                        ..Enqueue::default()
                    }
                }
            }
            Ok(report) => {
                metrics.fanout(Ok(&report.result));
                tracing::error!(
                    outbox_id = outbox.id,
                    outcome = report.result.outcome.label(),
                    target_room_count,
                    "Failed to materialize canonical outbox fanout"
                );
                Enqueue {
                    insert_failures: 1,
                    ..Enqueue::default()
                }
            }
            Err(error) => {
                metrics.fanout(Err(&error));
                tracing::error!(outbox_id = outbox.id, outcome = error.result.outcome.label(), target_room_count, %error, "Failed to materialize canonical outbox fanout");
                Enqueue {
                    insert_failures: 1,
                    ..Enqueue::default()
                }
            }
        }
    }

    async fn fanout_failure(&self, outbox: &Outbox, reason: &str) -> Enqueue {
        let applied = self.inner.store.apply_fanout_failure(outbox, reason).await;
        self.inner
            .metrics
            .lifecycle("fanout_failure", applied.as_ref(), 1);
        match applied {
            Ok(result) if result.outcome == ApplyOutcome::Applied => {}
            Ok(result) => tracing::error!(
                outbox_id = outbox.id,
                outcome = result.outcome.label(),
                "Failed to persist canonical outbox fanout failure"
            ),
            Err(error) => tracing::error!(
                outbox_id = outbox.id,
                outcome = error.result.outcome.label(),
                %error,
                "Failed to persist canonical outbox fanout failure"
            ),
        }
        Enqueue {
            lookup_failures: 1,
            ..Enqueue::default()
        }
    }

    async fn suppressed(&self, outbox: &Outbox, rooms: &[String]) -> HashSet<String> {
        let Some(catchup) = (!rooms.is_empty())
            .then(|| LiveCatchup::from_outbox(outbox.kind, &outbox.payload))
            .flatten()
        else {
            return HashSet::new();
        };
        let keys: Vec<String> = rooms
            .iter()
            .map(|room| catchup.marker_key(room, &outbox.channel_id))
            .collect();
        let metrics = &self.inner.metrics;
        let markers = match self.inner.kv.get_many(&keys).await {
            Ok(markers) => markers,
            Err(error) => {
                tracing::warn!(channel_id = %outbox.channel_id, video_id = %catchup.video_id, %error, "Failed to read live catchup upcoming suppression marker");
                for _ in rooms {
                    metrics.suppression(Suppression::CacheError);
                }
                return HashSet::new();
            }
        };
        let now = OffsetDateTime::now_utc();
        rooms
            .iter()
            .zip(markers)
            .filter_map(|(room, marker)| {
                let verdict = marker_verdict(marker?.as_bytes(), now);
                let site = Marker {
                    room,
                    channel_id: &outbox.channel_id,
                    video_id: &catchup.video_id,
                };
                self.observe_marker(site, verdict).then(|| room.clone())
            })
            .collect()
    }

    fn observe_marker(&self, site: Marker<'_>, verdict: MarkerVerdict) -> bool {
        let metrics = &self.inner.metrics;
        let room_id = hololive_shared::privacylog::identifier_token(site.room);
        let Marker {
            channel_id,
            video_id,
            ..
        } = site;
        match verdict {
            MarkerVerdict::Suppressed => {
                metrics.suppression(Suppression::Suppressed);
                true
            }
            MarkerVerdict::Stale => false,
            MarkerVerdict::Unreadable => {
                tracing::warn!(
                    room_id,
                    channel_id,
                    video_id,
                    "Failed to read live catchup upcoming suppression marker"
                );
                metrics.suppression(Suppression::CacheError);
                false
            }
            MarkerVerdict::InvalidTime => {
                tracing::warn!(
                    room_id,
                    channel_id,
                    video_id,
                    "Invalid live catchup upcoming suppression marker"
                );
                metrics.suppression(Suppression::InvalidMarker);
                false
            }
        }
    }
}
