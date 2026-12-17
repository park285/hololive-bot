use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_shared::contracts::sourceobservation::{
    LIVE_CHECK_CONTRACT_GENERATION, LIVE_SNAPSHOT_METADATA_CONTRACT_GENERATION,
    LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION, ObservationKind, Provider,
    VIDEO_LIFECYCLE_CONTRACT_GENERATION, VIDEO_LIFECYCLE_SCHEMA_VERSION,
    VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION,
};

use super::application::Application;
use super::error::{Invalid, TextProblem};

pub const MAX_CLAIM_BATCH_SIZE: usize = 100;
pub const MAX_ATTEMPTS: i16 = 64;
pub(super) const MAX_ERROR_CODE_BYTES: usize = 128;
pub(super) const MAX_ERROR_TEXT_BYTES: usize = 2048;
const MAX_LEASE_DURATION: Duration = Duration::from_mins(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ContractVersion {
    pub provider: Provider,
    pub kind: ObservationKind,
    pub schema: i16,
    pub generation: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SupportedContracts(HashSet<ContractVersion>);

impl SupportedContracts {
    pub fn new(versions: impl IntoIterator<Item = ContractVersion>) -> Self {
        Self(versions.into_iter().collect())
    }

    pub fn initial() -> Self {
        use ObservationKind as Kind;
        use Provider::{Holodex, HololiveOfficial, YouTubeJs};
        let version = |provider, kind, schema, generation| ContractVersion {
            provider,
            kind,
            schema,
            generation,
        };
        Self::new([
            version(
                YouTubeJs,
                Kind::LiveSnapshot,
                1,
                LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION,
            ),
            version(
                YouTubeJs,
                Kind::VideoLiveCheck,
                VIDEO_LIFECYCLE_SCHEMA_VERSION,
                VIDEO_LIFECYCLE_CONTRACT_GENERATION,
            ),
            version(YouTubeJs, Kind::CommunityPage, 1, 1),
            version(
                YouTubeJs,
                Kind::VideoList,
                1,
                VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION,
            ),
            version(YouTubeJs, Kind::ShortsList, 1, 1),
            version(YouTubeJs, Kind::ChannelProfile, 1, 1),
            version(YouTubeJs, Kind::ChannelPhoto, 1, 1),
            version(
                YouTubeJs,
                Kind::ChannelLiveCheck,
                1,
                LIVE_CHECK_CONTRACT_GENERATION,
            ),
            version(
                Holodex,
                Kind::LiveSnapshot,
                1,
                LIVE_SNAPSHOT_METADATA_CONTRACT_GENERATION,
            ),
            version(Holodex, Kind::Schedule, 1, 1),
            version(Holodex, Kind::ChannelPhoto, 1, 1),
            version(HololiveOfficial, Kind::Schedule, 1, 1),
        ])
    }

    pub fn supports(&self, version: &ContractVersion) -> bool {
        self.0.contains(version)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimOptions {
    pub consumer_name: String,
    pub lease_owner: String,
    pub kinds: Vec<ObservationKind>,
    pub limit: usize,
    pub lease_duration: Duration,
}

impl ClaimOptions {
    pub(super) fn validate(&self) -> Result<(), Invalid> {
        validate_text("consumer name", &self.consumer_name, 128)?;
        validate_text("lease owner", &self.lease_owner, 128)?;
        validate_kinds(&self.kinds)?;
        if !(1..=MAX_CLAIM_BATCH_SIZE).contains(&self.limit) {
            return Err(Invalid::ClaimLimit);
        }
        if !(Duration::from_secs(1)..=MAX_LEASE_DURATION).contains(&self.lease_duration) {
            return Err(Invalid::LeaseDuration);
        }
        Ok(())
    }
}

fn validate_kinds(kinds: &[ObservationKind]) -> Result<(), Invalid> {
    if kinds.is_empty() {
        return Err(Invalid::KindsEmpty);
    }
    let mut seen = HashSet::with_capacity(kinds.len());
    match kinds.iter().find(|kind| !seen.insert(**kind)) {
        Some(kind) => Err(Invalid::DuplicateKind(*kind)),
        None => Ok(()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimedBatch {
    pub consumer_name: String,
    pub claims: Vec<ClaimWork>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimWork {
    pub attempt_count: i16,
    pub observation_id: i64,
    pub lease_token: String,
    pub kind: ObservationKind,
    pub subject_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ClaimKey {
    pub observation_id: i64,
    pub lease_token: String,
}

impl ClaimWork {
    pub fn claim(&self, consumer_name: &str) -> Claim {
        Claim {
            consumer_name: consumer_name.to_owned(),
            observation_id: self.observation_id,
            lease_token: self.lease_token.clone(),
        }
    }

    pub fn key(&self) -> ClaimKey {
        ClaimKey {
            observation_id: self.observation_id,
            lease_token: self.lease_token.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub consumer_name: String,
    pub observation_id: i64,
    pub lease_token: String,
}

impl Claim {
    pub(super) fn validate(&self) -> Result<(), Invalid> {
        validate_text("consumer name", &self.consumer_name, 128)?;
        if self.observation_id <= 0 {
            return Err(Invalid::ObservationId);
        }
        if !lowercase_hex_token(&self.lease_token) {
            return Err(Invalid::LeaseToken);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reconciled {
    pub applications: Vec<Application>,
    pub live_runtime_video_ids: Vec<String>,
    pub notifications_queued: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finalized {
    pub reconciled: Reconciled,
    pub unsupported: bool,
    pub effective_at: SystemTime,
    pub source_event_fallback: bool,
}

impl Default for Finalized {
    fn default() -> Self {
        Self {
            reconciled: Reconciled::default(),
            unsupported: false,
            effective_at: UNIX_EPOCH,
            source_event_fallback: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryInput {
    pub attempt_count: i16,
    pub observation_id: i64,
    pub lease_token: String,
    pub delay: Duration,
    pub error_code: String,
    pub error_detail: String,
}

impl RetryInput {
    pub(super) fn validate(&self) -> Result<(), Invalid> {
        if self.observation_id <= 0 || !lowercase_hex_token(&self.lease_token) {
            return Err(Invalid::FailureIdentity);
        }
        if !(1..=MAX_ATTEMPTS).contains(&self.attempt_count) {
            return Err(Invalid::AttemptCount);
        }
        if self.delay > Duration::from_hours(24) {
            return Err(Invalid::RetryDelay);
        }
        validate_error_fields(&self.error_code, &self.error_detail)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInput {
    pub observation_id: i64,
    pub lease_token: String,
    pub attempt_count: i16,
}

impl ReleaseInput {
    pub(super) fn validate(&self) -> Result<(), Invalid> {
        if self.observation_id <= 0 || !lowercase_hex_token(&self.lease_token) {
            return Err(Invalid::FailureIdentity);
        }
        if !(1..=MAX_ATTEMPTS).contains(&self.attempt_count) {
            return Err(Invalid::AttemptCount);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeadLetterInput {
    pub observation_id: i64,
    pub lease_token: String,
    pub error_code: String,
    pub error_detail: String,
}

impl DeadLetterInput {
    pub(super) fn validate(&self) -> Result<(), Invalid> {
        if self.observation_id <= 0 || !lowercase_hex_token(&self.lease_token) {
            return Err(Invalid::FailureIdentity);
        }
        validate_error_fields(&self.error_code, &self.error_detail)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayEpochInput {
    pub activated_by: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayEpoch {
    pub cutoff_received_at: SystemTime,
    pub activated_by: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayEpochActivation {
    pub epoch: ReplayEpoch,
    pub activated: bool,
}

fn validate_error_fields(code: &str, detail: &str) -> Result<(), Invalid> {
    validate_text("error code", code, MAX_ERROR_CODE_BYTES)?;
    if detail.len() > MAX_ERROR_TEXT_BYTES {
        return Err(Invalid::ErrorDetail);
    }
    Ok(())
}

pub(super) fn validate_text(field: &'static str, value: &str, max: usize) -> Result<(), Invalid> {
    let problem = if value.trim().is_empty() {
        TextProblem::Empty
    } else if value.trim() != value {
        TextProblem::Padded
    } else if value.len() > max {
        TextProblem::TooLong(max)
    } else {
        return Ok(());
    };
    Err(Invalid::Text { field, problem })
}

pub(super) fn lowercase_hex_token(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn bounded_error_detail(value: &str) -> &str {
    &value[..value.floor_char_boundary(MAX_ERROR_TEXT_BYTES)]
}
