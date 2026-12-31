use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use hololive_alarm_core::keys;
use hololive_alarm_core::kv::{Hashes, Kv, KvError};
use hololive_alarm_core::marker::{MarkerVerdict, marker_verdict};
use hololive_shared::privacylog::pseudonym;
use hololive_shared::rfc3339::{self, Timestamp};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use time::{Duration, OffsetDateTime, UtcOffset};
use tokio_util::task::task_tracker::{TaskTracker, TrackedFuture};

use super::policy::schedule_change_message;

#[cfg(test)]
mod tests;

pub const NOTIFICATION_TTL: std::time::Duration = std::time::Duration::from_hours(24);
const CLAIMED: &str = "1";
const START_FIELD: &str = "start_scheduled";

#[derive(Debug, Error)]
pub enum DedupError {
    #[error("dedup claim setnx: claim_key_token={}: {source}", pseudonym(key))]
    Claim {
        key: String,
        #[source]
        source: KvError,
    },
    #[error("{operation}: {source}")]
    Store {
        operation: &'static str,
        #[source]
        source: KvError,
    },
    #[error("{operation}: {source}")]
    Decode {
        operation: &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error("encode dedup marker: {0}")]
    Encode(#[source] serde_json::Error),
}

fn store(operation: &'static str) -> impl FnOnce(KvError) -> DedupError {
    move |source| DedupError::Store { operation, source }
}

#[derive(Serialize)]
struct UpcomingMarker {
    notified_at: String,
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct LogicalSchedule {
    #[serde(default)]
    stream_id: String,
    #[serde(default)]
    start_scheduled: String,
    #[serde(default)]
    notified_at: String,
}

pub fn minute(at: OffsetDateTime) -> OffsetDateTime {
    let utc = at.to_offset(UtcOffset::UTC);
    utc - Duration::seconds(i64::from(utc.second()))
        - Duration::nanoseconds(i64::from(utc.nanosecond()))
}

pub fn format_scheduled(at: OffsetDateTime) -> String {
    rfc3339::format(minute(at))
}

fn format_seconds(at: OffsetDateTime) -> String {
    let utc = at.to_offset(UtcOffset::UTC);
    rfc3339::format(utc - Duration::nanoseconds(i64::from(utc.nanosecond())))
}

fn parse_scheduled(raw: &str) -> Option<OffsetDateTime> {
    raw.trim()
        .parse::<Timestamp>()
        .ok()
        .map(|at| minute(at.get()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleChange {
    pub previous: OffsetDateTime,
    pub current: OffsetDateTime,
    pub message: &'static str,
}

impl ScheduleChange {
    fn between(previous: &str, current: OffsetDateTime) -> Option<Self> {
        let previous = parse_scheduled(previous)?;
        let current = minute(current);
        let message = schedule_change_message(previous, current);
        (!message.is_empty()).then_some(Self {
            previous,
            current,
            message,
        })
    }

    pub fn previous_text(&self) -> String {
        format_scheduled(self.previous)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Subject<'a> {
    pub channel_id: &'a str,
    pub stream_id: &'a str,
    pub title: &'a str,
}

impl<'a> Subject<'a> {
    pub const fn event(&self, room_id: &'a str) -> keys::Event<'a> {
        keys::Event {
            room_id,
            channel_id: self.channel_id,
            stream_id: self.stream_id,
            title: self.title,
        }
    }
}

type HeldUntilTaken = Option<HashSet<String>>;

#[derive(Clone)]
pub struct Outstanding(Arc<Mutex<HeldUntilTaken>>);

impl Default for Outstanding {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Some(HashSet::new()))))
    }
}

impl Outstanding {
    fn lock(&self) -> MutexGuard<'_, HeldUntilTaken> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hold(&self, key: String) -> Result<(), String> {
        let mut state = self.lock();
        let Some(held) = state.as_mut() else {
            return Err(key);
        };
        held.insert(key);
        Ok(())
    }

    pub fn forget(&self, keys: &[String]) {
        if let Some(held) = self.lock().as_mut() {
            for key in keys {
                held.remove(key);
            }
        }
    }

    pub fn take(&self) -> HashSet<String> {
        self.lock().take().unwrap_or_default()
    }
}

pub struct Dedup<K> {
    kv: Arc<K>,
    background: TaskTracker,
}

impl<K> Clone for Dedup<K> {
    fn clone(&self) -> Self {
        Self {
            kv: Arc::clone(&self.kv),
            background: self.background.clone(),
        }
    }
}

impl<K: Kv + Hashes> Dedup<K> {
    pub fn new(kv: Arc<K>) -> Self {
        Self {
            kv,
            background: TaskTracker::new(),
        }
    }

    async fn claim(
        &self,
        key: &str,
        owner: &str,
        outstanding: &Outstanding,
    ) -> Result<bool, DedupError> {
        let dedup = self.clone();
        let outstanding = outstanding.clone();
        let claimed = key.to_owned();
        let owner = owner.to_owned();
        let survives_caller = self.background.spawn(async move {
            let acquired = dedup.kv.set_nx(&claimed, &owner, NOTIFICATION_TTL).await?;
            if acquired && let Err(claimed) = outstanding.hold(claimed) {
                dedup
                    .release(
                        &[claimed],
                        "failed to release a claim acquired after its dispatch was cancelled",
                    )
                    .await;
            }
            Ok(acquired)
        });
        let acquired = survives_caller
            .await
            .unwrap_or_else(|error| Err(KvError::new(error)))
            .map_err(|source| DedupError::Claim {
                key: key.to_owned(),
                source,
            })?;
        tracing::debug!(claim_key_token = %pseudonym(key), acquired, "dedup claim result");
        Ok(acquired)
    }

    pub async fn claim_pair(
        &self,
        first: &str,
        second: &str,
        owner: &str,
        outstanding: &Outstanding,
    ) -> Result<bool, DedupError> {
        if !self.claim(first, owner, outstanding).await? {
            return Ok(false);
        }
        let second = self.claim(second, owner, outstanding).await;
        if !matches!(second, Ok(true)) {
            let first = [first.to_owned()];
            self.release(
                &first,
                "release notification claim after logical dedup skip",
            )
            .await;
            outstanding.forget(&first);
        }
        second
    }

    pub async fn release(&self, claim_keys: &[String], message: &'static str) {
        if claim_keys.is_empty() {
            return;
        }
        if let Err(error) = self.kv.delete(claim_keys).await {
            tracing::warn!(%error, "{message}");
        }
    }

    pub async fn held(
        &self,
        claims: Vec<(String, String)>,
    ) -> Result<Vec<(String, String)>, DedupError> {
        if claims.is_empty() {
            return Ok(claims);
        }
        let keys: Vec<String> = claims.iter().map(|(key, _)| key.clone()).collect();
        let stored = self
            .kv
            .get_many(&keys)
            .await
            .map_err(store("read alarm claims left by an earlier process"))?;
        Ok(claims
            .into_iter()
            .zip(stored)
            .filter(|((_, owner), stored)| stored.as_deref() == Some(owner.as_str()))
            .map(|(claim, _)| claim)
            .collect())
    }

    pub async fn discard(&self, claim_keys: &[String]) -> Result<u64, DedupError> {
        self.kv
            .delete(claim_keys)
            .await
            .map_err(store("release alarm claims left by an earlier process"))
    }

    pub fn release_detached(
        &self,
        runtime: &tokio::runtime::Handle,
        claim_keys: Vec<String>,
        message: &'static str,
    ) {
        let dedup = self.clone();
        self.background.spawn_on(
            async move {
                dedup.release(&claim_keys, message).await;
            },
            runtime,
        );
    }

    pub fn tracked<F: Future>(&self, work: F) -> TrackedFuture<F> {
        self.background.track_future(work)
    }

    pub async fn drain(&self) {
        self.background.close();
        self.background.wait().await;
    }

    pub async fn schedule_change_keys(
        &self,
        event: keys::Event<'_>,
        start: OffsetDateTime,
        previous: &str,
    ) -> Result<Option<[String; 2]>, DedupError> {
        let Some(old) = self.previous_schedule(event, start, previous).await? else {
            return Ok(None);
        };
        let new = minute(start);
        if old == new {
            return Ok(None);
        }
        Ok(Some([
            event.room_transition(old, new),
            event.schedule_transition(old, new),
        ]))
    }

    pub async fn claim_schedule_change(
        &self,
        event: keys::Event<'_>,
        start: OffsetDateTime,
        previous: &str,
        owner: &str,
        outstanding: &Outstanding,
    ) -> Result<Option<Vec<String>>, DedupError> {
        let Some([room, logical]) = self.schedule_change_keys(event, start, previous).await? else {
            return Ok(None);
        };
        if !self.claim(&room, owner, outstanding).await? {
            return Ok(None);
        }
        match self.claim(&logical, owner, outstanding).await {
            Ok(true) => Ok(Some(vec![room, logical])),
            outcome => {
                self.release(
                    std::slice::from_ref(&room),
                    "failed to release claims after schedule change dedup skip",
                )
                .await;
                outstanding.forget(&[room]);
                outcome.map(|_| None)
            }
        }
    }

    async fn previous_schedule(
        &self,
        event: keys::Event<'_>,
        start: OffsetDateTime,
        previous: &str,
    ) -> Result<Option<OffsetDateTime>, DedupError> {
        if let Some(old) = parse_scheduled(previous) {
            return Ok(Some(old));
        }
        if let Some(change) = self.stream_change(event.stream_id, start).await? {
            return Ok(Some(change.previous));
        }
        let rooms = [event.room_id.to_owned()];
        let subject = Subject {
            channel_id: event.channel_id,
            stream_id: event.stream_id,
            title: event.title,
        };
        let mut changes = self.logical_changes(&rooms, subject, start).await?;
        Ok(changes.remove(event.room_id).map(|change| change.previous))
    }

    async fn stream_change(
        &self,
        stream_id: &str,
        current: OffsetDateTime,
    ) -> Result<Option<ScheduleChange>, DedupError> {
        if stream_id.trim().is_empty() {
            return Ok(None);
        }
        let fields = self.notified_fields(stream_id).await?;
        Ok(fields
            .get(START_FIELD)
            .and_then(|previous| ScheduleChange::between(previous, current)))
    }

    async fn notified_fields(
        &self,
        stream_id: &str,
    ) -> Result<HashMap<String, String>, DedupError> {
        let mut hashes = self
            .kv
            .hash_all(&[keys::notified(stream_id)])
            .await
            .map_err(store("read notified hash fields"))?;
        Ok(hashes.pop().unwrap_or_default())
    }

    async fn logical_changes(
        &self,
        rooms: &[String],
        subject: Subject<'_>,
        current: OffsetDateTime,
    ) -> Result<HashMap<String, ScheduleChange>, DedupError> {
        let eligible: Vec<&String> = rooms
            .iter()
            .filter(|room| !room.trim().is_empty() && !subject.channel_id.trim().is_empty())
            .collect();
        let index_keys: Vec<String> = eligible
            .iter()
            .map(|room| subject.event(room).schedule_index())
            .collect();
        let values = self
            .kv
            .get_many(&index_keys)
            .await
            .map_err(store("detect logical schedule change: get schedule index"))?;
        let mut changes = HashMap::new();
        for (room, value) in eligible.into_iter().zip(values) {
            if let Some(change) = logical_change(value.as_deref(), current)? {
                changes.insert(room.clone(), change);
            }
        }
        Ok(changes)
    }

    pub async fn detect_changes(
        &self,
        rooms: &[String],
        subject: Subject<'_>,
        current: OffsetDateTime,
    ) -> Result<HashMap<String, ScheduleChange>, DedupError> {
        if rooms.is_empty() {
            return Ok(HashMap::new());
        }
        if let Some(change) = self.stream_change(subject.stream_id, current).await? {
            return Ok(rooms
                .iter()
                .map(|room| (room.clone(), change.clone()))
                .collect());
        }
        self.logical_changes(rooms, subject, current).await
    }

    pub async fn mark_notified(
        &self,
        stream_id: &str,
        start: OffsetDateTime,
        minutes: i64,
    ) -> Result<(), DedupError> {
        let key = keys::notified(stream_id);
        let scheduled = format_scheduled(start);
        let existing = self.notified_fields(stream_id).await?;
        if existing
            .get(START_FIELD)
            .is_some_and(|previous| !previous.is_empty() && *previous != scheduled)
        {
            self.kv
                .delete(std::slice::from_ref(&key))
                .await
                .map_err(store("mark as notified: reset old schedule hash"))?;
        }
        let fields = [
            (START_FIELD.to_owned(), scheduled),
            (minutes.to_string(), CLAIMED.to_owned()),
        ];
        self.kv
            .hash_merge(&key, &fields, NOTIFICATION_TTL)
            .await
            .map_err(store("mark as notified: hmset fields"))
    }

    pub async fn recently_notified(
        &self,
        stream_ids: &[String],
    ) -> Result<HashSet<String>, DedupError> {
        let unique = unique_trimmed(stream_ids);
        if unique.is_empty() {
            return Ok(HashSet::new());
        }
        let notified_keys: Vec<String> = unique.iter().map(|id| keys::notified(id)).collect();
        let hashes = self
            .kv
            .hash_all(&notified_keys)
            .await
            .map_err(store("recently notified stream ids"))?;
        Ok(unique
            .into_iter()
            .zip(hashes)
            .filter(|(_, fields)| {
                fields
                    .keys()
                    .any(|field| field != START_FIELD && field.parse::<i64>().is_ok())
            })
            .map(|(stream_id, _)| stream_id)
            .collect())
    }

    pub async fn mark_upcoming(
        &self,
        event: keys::Event<'_>,
        start: OffsetDateTime,
        now: OffsetDateTime,
    ) -> Result<(), DedupError> {
        let notified_at = format_seconds(now);
        let marker = UpcomingMarker {
            notified_at: notified_at.clone(),
        };
        self.write_json(
            &event.upcoming(start),
            &marker,
            "mark upcoming event notified: set cache key",
        )
        .await?;
        let observed = LogicalSchedule {
            stream_id: event.stream_id.trim().to_owned(),
            start_scheduled: format_scheduled(start),
            notified_at,
        };
        self.write_json(
            &event.schedule_index(),
            &observed,
            "mark logical schedule observed: set cache key",
        )
        .await
    }

    async fn write_json(
        &self,
        key: &str,
        value: &(impl Serialize + Sync),
        operation: &'static str,
    ) -> Result<(), DedupError> {
        let json = serde_json::to_string(value).map_err(DedupError::Encode)?;
        self.kv
            .set(key, &json, NOTIFICATION_TTL)
            .await
            .map_err(store(operation))
    }

    pub async fn upcoming_markers(
        &self,
        rooms: &[String],
        subject: Subject<'_>,
        start: OffsetDateTime,
        now: OffsetDateTime,
    ) -> Result<Vec<bool>, DedupError> {
        let marker_keys: Vec<String> = rooms
            .iter()
            .map(|room| subject.event(room).upcoming(start))
            .collect();
        let values = self.kv.get_many(&marker_keys).await.map_err(store(
            "recently notified upcoming rooms: get upcoming event marker",
        ))?;
        Ok(marker_keys
            .iter()
            .zip(values)
            .map(|(key, value)| suppresses_catchup(key, value.as_deref(), now))
            .collect())
    }
}

fn logical_change(
    value: Option<&str>,
    current: OffsetDateTime,
) -> Result<Option<ScheduleChange>, DedupError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let data: LogicalSchedule = serde_json::from_str(raw).map_err(|source| DedupError::Decode {
        operation: "detect logical schedule change: get schedule index",
        source,
    })?;
    Ok(ScheduleChange::between(&data.start_scheduled, current))
}

fn suppresses_catchup(key: &str, marker: Option<&str>, now: OffsetDateTime) -> bool {
    let Some(marker) = marker else {
        return false;
    };
    match marker_verdict(marker.as_bytes(), now) {
        Ok(MarkerVerdict::Suppressed) => true,
        Ok(MarkerVerdict::Stale) => false,
        Ok(MarkerVerdict::InvalidTime(notified_at)) => {
            tracing::warn!(
                upcoming_key_token = %pseudonym(key),
                notified_at = %notified_at,
                "upcoming event notified timestamp corrupted, treating as not notified"
            );
            false
        }
        Err(error) => {
            tracing::warn!(
                upcoming_key_token = %pseudonym(key),
                %error,
                "upcoming event marker undecodable, treating as not notified"
            );
            false
        }
    }
}

fn unique_trimmed(values: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .iter()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty() && seen.insert(*value))
        .map(str::to_owned)
        .collect()
}
