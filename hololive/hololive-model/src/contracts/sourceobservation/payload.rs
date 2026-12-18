#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use hololive_shared::rfc3339::Timestamp;
use hololive_shared::strictjson;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::canonical::{CanonicalError, MAX_PAYLOAD_BYTES, canonicalize_json};
use super::community::CommunityPayloadV1;
use super::error::{Checked, ObservationError, reject};
use super::lists::{ShortsListV1, VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION, VideoListV1};
use super::live::{
    LIVE_SNAPSHOT_METADATA_CONTRACT_GENERATION, LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION,
    LiveSnapshotV1,
};
use super::livecheck::{
    ChannelLiveCheckV1, LIVE_CHECK_CONTRACT_GENERATION, VIDEO_LIFECYCLE_CONTRACT_GENERATION,
    VIDEO_LIFECYCLE_SCHEMA_VERSION, VideoLiveCheckV1,
};
use super::model::{Completeness, ObservationKind};
use super::profile::{ChannelPhotoV1, ChannelProfileV1};
use super::schedule::ScheduleSnapshotV1;

pub(super) struct DecodeInput<'a> {
    pub(super) kind: ObservationKind,
    pub(super) subject_key: &'a str,
    pub(super) completeness: Completeness,
    pub(super) contract_generation: i64,
    pub(super) scheduled_for: Timestamp,
    pub(super) observed_at: Timestamp,
    pub(super) schema_version: i16,
    pub(super) schedule_observed_at: &'a BTreeMap<String, Timestamp>,
}

pub(super) struct Canonical {
    pub(super) payload: String,
    pub(super) scope: String,
}

pub(super) fn canonical_payload_and_scope(
    raw: &str,
    input: &DecodeInput<'_>,
) -> Checked<Canonical> {
    if raw.len() > MAX_PAYLOAD_BYTES {
        return Err(ObservationError::PayloadTooLarge(format!(
            "source observation payload is too large: raw payload exceeds {MAX_PAYLOAD_BYTES} bytes"
        )));
    }
    if raw.is_empty() {
        return reject("payload is empty");
    }
    if !input.schedule_observed_at.is_empty() && input.kind != ObservationKind::LiveSnapshot {
        return reject(format!(
            "schedule observation times are not allowed for {:?}",
            input.kind.as_str()
        ));
    }
    match input.kind {
        ObservationKind::CommunityPage => community(raw, input),
        ObservationKind::VideoList => video_list(raw, input),
        ObservationKind::ShortsList => shorts_list(raw, input),
        ObservationKind::LiveSnapshot => live_snapshot(raw, input),
        ObservationKind::ChannelProfile => channel_profile(raw, input),
        ObservationKind::ChannelPhoto => channel_photo(raw, input),
        ObservationKind::Schedule => schedule(raw, input),
        ObservationKind::ChannelLiveCheck => channel_live_check(raw, input),
        ObservationKind::VideoLiveCheck => video_live_check(raw, input),
    }
}

fn decode<T: DeserializeOwned>(raw: &str, what: &str) -> Checked<T> {
    strictjson::decode(raw.as_bytes())
        .map_err(|error| ObservationError::invalid(format!("decode {what} payload: {error}")))
}

fn pair<P: Serialize, C: Serialize>(payload: &P, coverage: &C) -> Checked<Canonical> {
    Ok(Canonical {
        payload: marshal_payload_v1(payload)?,
        scope: canonical_json(coverage)?,
    })
}

fn paginated(kind: ObservationKind, completeness: Completeness, exhausted: bool) -> Checked<()> {
    if completeness == Completeness::Complete && !exhausted {
        return reject(format!(
            "{} payload cannot be COMPLETE when coverage is not exhausted",
            kind.as_str()
        ));
    }
    Ok(())
}

fn community(raw: &str, input: &DecodeInput<'_>) -> Checked<Canonical> {
    let mut value: CommunityPayloadV1 = decode(raw, "community")?;
    value.normalize(input.subject_key)?;
    paginated(input.kind, input.completeness, value.coverage.exhausted)?;
    pair(&value, &value.coverage)
}

fn video_list(raw: &str, input: &DecodeInput<'_>) -> Checked<Canonical> {
    if input.contract_generation != VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION {
        return reject(format!(
            "unsupported video list contract generation {}",
            input.contract_generation
        ));
    }
    let mut value: VideoListV1 = decode(raw, "video list")?;
    value.normalize(input.subject_key)?;
    for video in &mut value.videos {
        video.validate_publication(input.observed_at)?;
    }
    paginated(input.kind, input.completeness, value.coverage.exhausted)?;
    pair(&value, &value.coverage)
}

fn shorts_list(raw: &str, input: &DecodeInput<'_>) -> Checked<Canonical> {
    let mut value: ShortsListV1 = decode(raw, "shorts list")?;
    value.normalize(input.subject_key)?;
    if value.videos.iter().any(|video| video.publication.is_some()) {
        return reject("shorts list must not carry video publication evidence");
    }
    paginated(input.kind, input.completeness, value.coverage.exhausted)?;
    pair(&value, &value.coverage)
}

fn live_snapshot(raw: &str, input: &DecodeInput<'_>) -> Checked<Canonical> {
    if input.contract_generation != LIVE_SNAPSHOT_METADATA_CONTRACT_GENERATION
        && input.contract_generation != LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION
    {
        return reject(format!(
            "unsupported live snapshot contract generation {}",
            input.contract_generation
        ));
    }
    let mut value: LiveSnapshotV1 = decode(raw, "live snapshot")?;
    value.normalize(input.subject_key)?;
    value.validate_query_proof(input)?;
    value.validate_schedule_observations(input)?;
    pair(&value, &value.coverage)
}

fn channel_profile(raw: &str, input: &DecodeInput<'_>) -> Checked<Canonical> {
    let mut value: ChannelProfileV1 = decode(raw, "channel profile")?;
    value.normalize(input.subject_key)?;
    pair(&value, &value.coverage)
}

fn channel_photo(raw: &str, input: &DecodeInput<'_>) -> Checked<Canonical> {
    let mut value: ChannelPhotoV1 = decode(raw, "channel photo")?;
    value.normalize(input.subject_key)?;
    pair(&value, &value.coverage)
}

fn schedule(raw: &str, input: &DecodeInput<'_>) -> Checked<Canonical> {
    let mut value: ScheduleSnapshotV1 = decode(raw, "schedule")?;
    value.normalize(input.subject_key)?;
    pair(&value, &value.coverage)
}

fn channel_live_check(raw: &str, input: &DecodeInput<'_>) -> Checked<Canonical> {
    if input.contract_generation != LIVE_CHECK_CONTRACT_GENERATION {
        return reject(format!(
            "unsupported channel live check contract generation {}",
            input.contract_generation
        ));
    }
    let value: ChannelLiveCheckV1 = decode(raw, "channel live check")?;
    value.normalize(input.subject_key, input.completeness)?;
    pair(&value, &value.coverage)
}

fn video_live_check(raw: &str, input: &DecodeInput<'_>) -> Checked<Canonical> {
    if input.contract_generation != VIDEO_LIFECYCLE_CONTRACT_GENERATION {
        return reject(format!(
            "unsupported video live check contract generation {}",
            input.contract_generation
        ));
    }
    let mut value: VideoLiveCheckV1 = decode(raw, "video live check")?;
    if input.schema_version != VIDEO_LIFECYCLE_SCHEMA_VERSION {
        return reject("video lifecycle generation requires schema 2");
    }
    if value.lifecycle_facts_trusted() {
        value.validate_lifecycle_v2(input.observed_at)?;
    }
    value.normalize(input.subject_key, input.completeness, input.observed_at)?;
    pair(&value, &value.coverage)
}

pub(super) fn canonical_json<T: Serialize>(value: &T) -> Checked<String> {
    let encoded = serde_json::to_vec(value)
        .map_err(|error| ObservationError::invalid(format!("marshal: {error}")))?;
    canonicalize_json(&encoded).map_err(|error| ObservationError::invalid(error.to_string()))
}

pub fn marshal_payload_v1<T: Serialize>(value: &T) -> Result<String, ObservationError> {
    let raw = serde_json::to_vec(value).map_err(|error| {
        ObservationError::invalid(format!("marshal source observation payload: {error}"))
    })?;
    if raw.len() > MAX_PAYLOAD_BYTES {
        return Err(too_large(&format!(
            "raw payload exceeds {MAX_PAYLOAD_BYTES} bytes"
        )));
    }
    let canonical = canonicalize_json(&raw).map_err(|error| match error {
        CanonicalError::TooLarge | CanonicalError::CanonicalTooLarge => {
            too_large(&error.to_string())
        }
        CanonicalError::Empty | CanonicalError::Invalid => {
            ObservationError::invalid(error.to_string())
        }
    })?;
    let size = jsonb_text_size(&canonical);
    if size > MAX_PAYLOAD_BYTES {
        return Err(too_large(&format!(
            "JSONB text is {size} bytes, maximum {MAX_PAYLOAD_BYTES}"
        )));
    }
    Ok(canonical)
}

fn too_large(detail: &str) -> ObservationError {
    ObservationError::PayloadTooLarge(format!("source observation payload is too large: {detail}"))
}

pub(super) fn jsonb_text_size(canonical: &str) -> usize {
    if canonical.len() <= MAX_PAYLOAD_BYTES / 2 {
        return canonical.len();
    }
    let mut size = canonical.len();
    let mut quoted = false;
    let mut bytes = canonical.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\\' if quoted => {
                bytes.next();
            }
            b'"' => quoted = !quoted,
            b':' | b',' if !quoted => size += 1,
            _ => {}
        }
    }
    size
}
