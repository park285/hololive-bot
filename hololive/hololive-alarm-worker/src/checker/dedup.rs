use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::sync::Arc;

use hololive_shared::privacylog::pseudonym;
use hololive_shared::rfc3339::{self, Timestamp};
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime, UtcOffset};

use super::policy::schedule_change_message;
use crate::keys;
use crate::kv::{Kv, KvError};

#[cfg(test)]
mod tests;

pub const NOTIFICATION_TTL: std::time::Duration = std::time::Duration::from_hours(24);
const CLAIMED: &str = "1";
const START_FIELD: &str = "start_scheduled";

pub type Hash = HashMap<String, String>;

pub trait Hashes: Send + Sync + 'static {
    fn hash_all(&self, keys: &[String]) -> impl Future<Output = Result<Vec<Hash>, KvError>> + Send;

    fn hash_merge(
        &self,
        key: &str,
        fields: &[(String, String)],
        ttl: std::time::Duration,
    ) -> impl Future<Output = Result<(), KvError>> + Send;
}

#[derive(Debug)]
pub enum DedupError {
    Claim {
        key: String,
        source: KvError,
    },
    Store {
        operation: &'static str,
        source: KvError,
    },
    Decode {
        operation: &'static str,
        source: serde_json::Error,
    },
    Encode(serde_json::Error),
}

impl fmt::Display for DedupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Claim { key, source } => write!(
                f,
                "dedup claim setnx: claim_key_token={}: {source}",
                pseudonym(key)
            ),
            Self::Store { operation, source } => write!(f, "{operation}: {source}"),
            Self::Decode { operation, source } => write!(f, "{operation}: {source}"),
            Self::Encode(source) => write!(f, "encode dedup marker: {source}"),
        }
    }
}

impl std::error::Error for DedupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Claim { source, .. } | Self::Store { source, .. } => Some(source),
            Self::Decode { source, .. } | Self::Encode(source) => Some(source),
        }
    }
}

fn store(operation: &'static str) -> impl FnOnce(KvError) -> DedupError {
    move |source| DedupError::Store { operation, source }
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct UpcomingMarker {
    #[serde(default)]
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
    Timestamp::parse(raw.trim()).map(|at| minute(at.get()))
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

#[derive(Debug)]
pub enum Marker {
    Absent,
    Recent,
    Stale,
    Undecodable(serde_json::Error),
}

pub struct Dedup<K> {
    kv: Arc<K>,
}

impl<K> Clone for Dedup<K> {
    fn clone(&self) -> Self {
        Self {
            kv: Arc::clone(&self.kv),
        }
    }
}

impl<K: Kv + Hashes> Dedup<K> {
    pub const fn new(kv: Arc<K>) -> Self {
        Self { kv }
    }

    async fn claim(&self, key: &str) -> Result<bool, DedupError> {
        let acquired = self
            .kv
            .set_nx(key, CLAIMED, NOTIFICATION_TTL)
            .await
            .map_err(|source| DedupError::Claim {
                key: key.to_owned(),
                source,
            })?;
        tracing::debug!(claim_key_token = %pseudonym(key), acquired, "dedup claim result");
        Ok(acquired)
    }

    pub async fn claim_pair(&self, first: &str, second: &str) -> Result<bool, DedupError> {
        if !self.claim(first).await? {
            return Ok(false);
        }
        let second = self.claim(second).await;
        if !matches!(second, Ok(true)) {
            self.release(
                &[first.to_owned()],
                "release notification claim after logical dedup skip",
            )
            .await;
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

    pub async fn claim_schedule_change(
        &self,
        event: keys::Event<'_>,
        start: OffsetDateTime,
        previous: &str,
    ) -> Result<Option<Vec<String>>, DedupError> {
        let Some(old) = self.previous_schedule(event, start, previous).await? else {
            return Ok(None);
        };
        let new = minute(start);
        if old == new {
            return Ok(None);
        }
        let room = event.room_transition(old, new);
        if !self.claim(&room).await? {
            return Ok(None);
        }
        let logical = event.schedule_transition(old, new);
        match self.claim(&logical).await {
            Ok(true) => Ok(Some(vec![room, logical])),
            outcome => {
                self.release(
                    std::slice::from_ref(&room),
                    "failed to release claims after schedule change dedup skip",
                )
                .await;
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
        (subject, start): (Subject<'_>, OffsetDateTime),
        window: (Duration, OffsetDateTime),
    ) -> Result<Vec<Marker>, DedupError> {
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
            .map(|(key, value)| marker(key, value.as_deref(), window))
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

fn marker(key: &str, value: Option<&str>, (window, now): (Duration, OffsetDateTime)) -> Marker {
    let Some(raw) = value else {
        return Marker::Absent;
    };
    let data: UpcomingMarker = match serde_json::from_str(raw) {
        Ok(data) => data,
        Err(error) => return Marker::Undecodable(error),
    };
    if data.notified_at.is_empty() {
        return Marker::Absent;
    }
    let Some(notified_at) = Timestamp::parse(&data.notified_at) else {
        tracing::warn!(
            upcoming_key_token = %pseudonym(key),
            notified_at = %data.notified_at,
            "upcoming event notified timestamp corrupted, treating as not notified"
        );
        return Marker::Stale;
    };
    if now - notified_at.get() <= window {
        Marker::Recent
    } else {
        Marker::Stale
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
