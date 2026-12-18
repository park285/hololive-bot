use std::cmp::Ordering;
use std::collections::BTreeMap;

use hololive_collector_core::collecterr::CollectError;
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, VideoAvailability, VideoPublicationStatus,
    VideoPublicationV1,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_shared::strictjson;
use serde::{Deserialize, Deserializer, Serialize};
use time::OffsetDateTime;

use super::drift;
use crate::{ContentItem, VideoLiveCheckResult};

pub const CONTENT_PUBLICATION_MAX_CALLS: usize = 2;
const CURSOR_VERSION: i64 = 1;
const MAX_CURSOR_ENTRIES: usize = 48;
const MAX_CURSOR_BYTES: usize = 16384;
const MAX_VIDEO_ID_BYTES: usize = 128;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Cursor {
    version: i64,
    pub scheduled_for: Timestamp,
    head_video_id: String,
    next_position: i64,
    #[serde(deserialize_with = "null_as_empty")]
    entries: Vec<Entry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Entry {
    pub video_id: String,
    attempted_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publication: Option<VideoPublicationV1>,
}

fn null_as_empty<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Entry>, D::Error> {
    Option::<Vec<Entry>>::deserialize(deserializer).map(Option::unwrap_or_default)
}

#[derive(Debug, Default)]
pub(super) struct Stored {
    pub scheduled_for: Option<Timestamp>,
    entries: BTreeMap<String, Entry>,
    head_video_id: String,
    next_position: usize,
}

pub(super) fn now() -> Result<Timestamp, CollectError> {
    Timestamp::new(OffsetDateTime::now_utc()).ok_or_else(|| {
        CollectError::new(
            CollectionErrorCode::InternalInvariant,
            FailureClass::Internal,
            "system clock is outside the representable range",
        )
    })
}

pub(super) fn load(raw: Option<&str>) -> Result<Stored, CollectError> {
    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
        return Ok(Stored::default());
    };
    let cursor: Cursor = strictjson::decode(raw.as_bytes())
        .map_err(|error| drift(&format!("decode publication cursor: {error}")))?;
    let next_position = usize::try_from(cursor.next_position).ok();
    let shaped = raw.len() <= MAX_CURSOR_BYTES
        && cursor.version == CURSOR_VERSION
        && !cursor.scheduled_for.is_zero()
        && cursor.head_video_id.len() <= MAX_VIDEO_ID_BYTES
        && cursor.entries.len() <= MAX_CURSOR_ENTRIES;
    let Some(next_position) = next_position.filter(|_| shaped) else {
        return Err(drift("publication cursor shape is invalid"));
    };
    Ok(Stored {
        scheduled_for: Some(cursor.scheduled_for),
        entries: stored_entries(cursor.entries, now()?)?,
        head_video_id: cursor.head_video_id,
        next_position,
    })
}

fn stored_entries(
    stored: Vec<Entry>,
    now: Timestamp,
) -> Result<BTreeMap<String, Entry>, CollectError> {
    let mut entries = BTreeMap::new();
    for entry in stored {
        if entry.video_id.is_empty()
            || entry.video_id.len() > MAX_VIDEO_ID_BYTES
            || entry.attempted_at.is_zero()
            || entry.attempted_at > now
        {
            return Err(drift("publication cursor entry is invalid"));
        }
        if let Some(publication) = &entry.publication {
            publication
                .validate(now)
                .map_err(|error| drift(&format!("validate cached publication: {error}")))?;
        }
        if entries.contains_key(&entry.video_id) {
            return Err(drift("publication cursor repeats a video"));
        }
        entries.insert(entry.video_id.clone(), entry);
    }
    Ok(entries)
}

pub(super) fn classify(
    result: &VideoLiveCheckResult,
    channel_id: &str,
    checked_at: Timestamp,
) -> VideoPublicationV1 {
    let unresolved = VideoPublicationV1 {
        status: Some(VideoPublicationStatus::Unresolved),
        checked_at,
        ..VideoPublicationV1::default()
    };
    if !result.identity_confirmed
        || result.channel_id != channel_id
        || matches!(
            result.availability,
            VideoAvailability::Unknown | VideoAvailability::PublicUnavailable
        )
    {
        return unresolved;
    }
    if result.is_upcoming == Some(true) {
        let premiere =
            result.is_live_content == Some(false) && result.waiting_state_confirmed == Some(true);
        return match result.scheduled_at {
            Some(at) if premiere => VideoPublicationV1 {
                status: Some(VideoPublicationStatus::UpcomingPremiere),
                scheduled_for: Some(at.utc()),
                ..unresolved
            },
            _ => unresolved,
        };
    }
    match result.published_at {
        Some(at) if at <= checked_at => VideoPublicationV1 {
            status: Some(VideoPublicationStatus::Published),
            published_at: Some(at.utc()),
            ..unresolved
        },
        _ => unresolved,
    }
}

pub(super) struct Candidate {
    pub position: usize,
    prior_attempt: Option<Timestamp>,
    pub entry_index: Option<usize>,
    distance: usize,
    new_head: bool,
}

impl Candidate {
    const fn fresh(&self) -> bool {
        self.prior_attempt.is_none()
    }

    fn order(&self, other: &Self) -> Ordering {
        other
            .new_head
            .cmp(&self.new_head)
            .then_with(|| other.fresh().cmp(&self.fresh()))
            .then_with(|| self.prior_attempt.cmp(&other.prior_attempt))
            .then_with(|| self.distance.cmp(&other.distance))
    }
}

pub(super) struct Plan {
    pub cursor: Cursor,
    pub candidates: Vec<Candidate>,
    pub entries: Vec<Entry>,
    pub publications: Vec<Option<VideoPublicationV1>>,
}

const fn reusable(publication: &VideoPublicationV1, item: &ContentItem) -> bool {
    match publication.status {
        Some(VideoPublicationStatus::Published) => !item.is_upcoming,
        Some(VideoPublicationStatus::UpcomingPremiere) => item.is_upcoming,
        Some(VideoPublicationStatus::Unresolved) | None => false,
    }
}

fn start(items: &[ContentItem], prior: &Stored) -> (Cursor, usize) {
    let mut cursor = Cursor {
        version: CURSOR_VERSION,
        ..Cursor::default()
    };
    let Some(head) = items.first() else {
        return (cursor, 0);
    };
    cursor.head_video_id.clone_from(&head.video_id);
    cursor.next_position = i64::try_from(prior.next_position % items.len()).unwrap_or(0);
    let new_prefix = items
        .iter()
        .position(|item| !prior.head_video_id.is_empty() && item.video_id == prior.head_video_id)
        .unwrap_or(0);
    (cursor, new_prefix)
}

pub(super) fn plan(items: &[ContentItem], prior: &Stored) -> Plan {
    let window = items.len();
    let (cursor, new_prefix) = start(items, prior);
    let next = usize::try_from(cursor.next_position).unwrap_or(0);
    let mut plan = Plan {
        cursor,
        candidates: Vec::with_capacity(window),
        entries: Vec::with_capacity(window.min(MAX_CURSOR_ENTRIES + CONTENT_PUBLICATION_MAX_CALLS)),
        publications: vec![None; window],
    };
    for (position, item) in items.iter().enumerate() {
        let mut candidate = Candidate {
            position,
            prior_attempt: None,
            entry_index: None,
            distance: (position + window - next) % window,
            new_head: position < new_prefix,
        };
        if let Some(previous) = prior.entries.get(&item.video_id) {
            candidate.entry_index = Some(plan.entries.len());
            plan.entries.push(previous.clone());
            let cached = previous.publication.as_ref();
            if cached.is_some_and(|publication| reusable(publication, item)) {
                plan.publications[position] = cached.cloned();
                continue;
            }
            let changed = cached.is_some_and(|publication| {
                publication.status != Some(VideoPublicationStatus::Unresolved)
            });
            if !changed {
                plan.publications[position] = cached.cloned();
                candidate.prior_attempt = Some(previous.attempted_at);
            }
        }
        plan.candidates.push(candidate);
    }
    plan.candidates.sort_by(Candidate::order);
    plan
}

impl Plan {
    pub fn record(&mut self, candidate: &Candidate, entry: Entry) {
        self.publications[candidate.position].clone_from(&entry.publication);
        match candidate.entry_index {
            Some(index) => self.entries[index] = entry,
            None => self.entries.push(entry),
        }
        let next = (candidate.position + 1) % self.publications.len();
        self.cursor.next_position = i64::try_from(next).unwrap_or(0);
    }

    pub fn finish(mut self) -> (Vec<Option<VideoPublicationV1>>, Cursor) {
        self.entries.sort_by(|left, right| {
            right
                .attempted_at
                .cmp(&left.attempted_at)
                .then_with(|| left.video_id.cmp(&right.video_id))
        });
        self.entries.truncate(MAX_CURSOR_ENTRIES);
        self.cursor.entries = self.entries;
        (self.publications, self.cursor)
    }
}

pub(super) fn entry(
    video_id: &str,
    publication: Option<VideoPublicationV1>,
) -> Result<Entry, CollectError> {
    let attempted_at = match &publication {
        Some(publication) => publication.checked_at,
        None => now()?,
    };
    Ok(Entry {
        video_id: video_id.to_owned(),
        attempted_at,
        publication,
    })
}

pub(super) fn marshal(mut cursor: Cursor) -> Result<String, CollectError> {
    loop {
        let raw = serde_json::to_string(&cursor).map_err(|error| {
            CollectError::new(
                CollectionErrorCode::InternalInvariant,
                FailureClass::Internal,
                format!("marshal publication cursor: {error}"),
            )
        })?;
        let separators = raw
            .bytes()
            .filter(|byte| matches!(byte, b':' | b','))
            .count();
        if raw.len() + separators <= MAX_CURSOR_BYTES {
            return Ok(raw);
        }
        if cursor.entries.pop().is_none() {
            return Err(CollectError::new(
                CollectionErrorCode::ResponseTooLarge,
                FailureClass::ResourceLimit,
                "publication cursor exceeds storage limit",
            ));
        }
    }
}

#[cfg(test)]
mod tests;
