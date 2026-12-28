use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use hololive_alarm_core::kv::Kv;
use hololive_alarm_core::marker::{MarkerVerdict, marker_verdict};
use hololive_model::contracts::alarm::AlarmKind;
use hololive_model::contracts::youtube::{OutboxKind, Video};
use hololive_shared::mekparkhost;
use hololive_store::kakaoroom::RoomLister;
use time::OffsetDateTime;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::Engine;
use super::metrics::{Enqueue, Suppression};
use crate::youtube::payload::LiveCatchup;
use crate::youtube::store::{ApplyOutcome, Outbox};

const LOOKUP_FAILED: &str = "subscriber lookup failed";
const PAUSED_LOOKUP_FAILED: &str = "paused room lookup failed";

#[derive(PartialEq, Eq, Hash)]
struct Target<'a> {
    channel: &'a str,
    alarm: AlarmKind,
    hosts: Vec<&'static str>,
}

type Rooms = Vec<Option<Vec<String>>>;

fn lookup(outbox: &Outbox) -> Result<Option<mekparkhost::Identity>, String> {
    if !mekparkhost::supports_hosts(&outbox.channel_id) {
        return Ok(None);
    }
    let video = serde_json::from_str::<Option<Video>>(&outbox.payload)
        .map_err(|error| format!("decode member subscription title: {error}"))?
        .ok_or_else(|| "member subscription payload must be an object".to_owned())?;
    Ok(Some(mekparkhost::identify(
        &outbox.channel_id,
        &video.fields.title,
    )))
}

impl<K: Kv, L: RoomLister + 'static> Engine<K, L> {
    pub(super) async fn materialize(&self, outboxes: &[Outbox]) {
        let started = Instant::now();
        let (targets, rooms) = self.subscribers(outboxes).await;
        let mut stats = Enqueue::default();
        for (outbox, target) in outboxes.iter().zip(targets) {
            let audience = target.and_then(|index| rooms[index].as_deref());
            stats.add(self.materialize_one(outbox, audience).await);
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

    async fn subscribers(&self, outboxes: &[Outbox]) -> (Vec<Option<usize>>, Rooms) {
        let slots = Arc::new(Semaphore::new(self.inner.config.lookup_parallelism));
        let mut tasks = JoinSet::new();
        let mut targets = Vec::with_capacity(outboxes.len());
        let mut indices = HashMap::new();
        let mut rooms = Vec::new();
        for outbox in outboxes {
            let identity = match lookup(outbox) {
                Ok(identity) => identity,
                Err(error) => {
                    tracing::warn!(
                        outbox_id = outbox.id,
                        %error,
                        "Failed to read member subscription title"
                    );
                    targets.push(None);
                    continue;
                }
            };
            let target = Target {
                channel: &outbox.channel_id,
                alarm: outbox.kind.alarm_kind(),
                hosts: identity
                    .iter()
                    .flat_map(|identity| identity.hosts.iter().map(|host| host.id))
                    .collect(),
            };
            let index = indices.entry(target).or_insert_with(|| {
                let index = rooms.len();
                rooms.push(None);
                let channel = outbox.channel_id.clone();
                let kind = outbox.kind;
                let engine = self.clone();
                let slots = Arc::clone(&slots);
                tasks.spawn(async move {
                    let _slot = slots.acquire_owned().await;
                    let audience = engine
                        .subscriber_rooms(&channel, kind, identity.as_ref())
                        .await;
                    (index, audience)
                });
                index
            });
            targets.push(Some(*index));
        }
        drop(indices);
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok((index, audience)) => rooms[index] = audience,
                Err(error) => tracing::warn!(%error, "Subscriber room lookup worker failed"),
            }
        }
        (targets, rooms)
    }

    async fn subscriber_rooms(
        &self,
        channel_id: &str,
        kind: OutboxKind,
        identity: Option<&mekparkhost::Identity>,
    ) -> Option<Vec<String>> {
        match self
            .inner
            .store
            .subscriber_rooms(channel_id, kind, identity)
            .await
        {
            Ok(rooms) => Some(rooms),
            Err(error) => {
                tracing::warn!(
                    channel_id = %channel_id,
                    alarm_type = kind.alarm_kind().into_str(),
                    %error,
                    "Failed to get subscribers for channel"
                );
                None
            }
        }
    }

    async fn materialize_one(&self, outbox: &Outbox, rooms: Option<&[String]>) -> Enqueue {
        let Some(rooms) = rooms else {
            return self.fanout_failure(outbox, LOOKUP_FAILED).await;
        };
        let suppressed = self.suppressed(outbox, rooms).await;
        let mut candidates: Vec<String> = rooms
            .iter()
            .filter(|room| !suppressed.contains(room.as_str()))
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
        candidates.retain(|room| !paused.contains(room));
        self.apply_fanout(outbox, &candidates, total - candidates.len())
            .await
    }

    async fn apply_fanout(&self, outbox: &Outbox, rooms: &[String], paused: usize) -> Enqueue {
        let target_room_count = rooms.len();
        let report = self.inner.store.materialize_fanout(outbox, rooms).await;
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
                    outcome = report.result.outcome.into_str(),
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
                tracing::error!(outbox_id = outbox.id, outcome = error.result.outcome.into_str(), target_room_count, %error, "Failed to materialize canonical outbox fanout");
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
                outcome = result.outcome.into_str(),
                "Failed to persist canonical outbox fanout failure"
            ),
            Err(error) => tracing::error!(
                outbox_id = outbox.id,
                outcome = error.result.outcome.into_str(),
                %error,
                "Failed to persist canonical outbox fanout failure"
            ),
        }
        Enqueue {
            lookup_failures: 1,
            ..Enqueue::default()
        }
    }

    async fn suppressed<'a>(&self, outbox: &Outbox, rooms: &'a [String]) -> HashSet<&'a str> {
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
                self.observe_marker(room, &outbox.channel_id, &catchup.video_id, &verdict)
                    .then_some(room.as_str())
            })
            .collect()
    }

    fn observe_marker(
        &self,
        room: &str,
        channel_id: &str,
        video_id: &str,
        verdict: &Result<MarkerVerdict, serde_json::Error>,
    ) -> bool {
        let metrics = &self.inner.metrics;
        match verdict {
            Ok(MarkerVerdict::Suppressed) => {
                metrics.suppression(Suppression::Suppressed);
                true
            }
            Ok(MarkerVerdict::Stale) => false,
            Err(_) => {
                tracing::warn!(
                    room_id = hololive_shared::privacylog::identifier_token(room),
                    channel_id,
                    video_id,
                    "Failed to read live catchup upcoming suppression marker"
                );
                metrics.suppression(Suppression::CacheError);
                false
            }
            Ok(MarkerVerdict::InvalidTime(_)) => {
                tracing::warn!(
                    room_id = hololive_shared::privacylog::identifier_token(room),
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
