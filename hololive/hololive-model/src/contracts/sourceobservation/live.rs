use std::collections::{BTreeMap, BTreeSet};

use hololive_shared::rfc3339::{self, Timestamp};
use serde::{Deserialize, Serialize};

use super::coverage::GlobalChannelCoverageV1;
use super::error::{Checked, reject};
use super::model::Completeness;
use super::payload::DecodeInput;
use super::text::{normalize_optional_time, validate_identifier, validate_optional_text};
use super::url::validate_https_url;

pub const LIVE_SNAPSHOT_METADATA_CONTRACT_GENERATION: i64 = 2;
pub const LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION: i64 = 3;
pub const LIVE_SCHEDULE_OBSERVATION_MAX_AGE: time::Duration = time::Duration::hours(6);
const QUERY_STATUSES: [&str; 3] = ["ENDED", "LIVE", "UPCOMING"];
const SESSION_STATUSES: [&str; 4] = ["UPCOMING", "LIVE", "ENDED", "CANCELLED"];
const MAX_SESSIONS: usize = 1000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LiveSnapshotQueryV1 {
    pub channel_id: String,
    pub source: String,
    pub statuses: Vec<String>,
    pub exhausted: bool,
    pub access_restricted: bool,
    pub page_count: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LiveSessionV1 {
    pub video_id: String,
    pub channel_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub topic_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub thumbnail_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule_observed_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<Timestamp>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LiveSnapshotV1 {
    pub sessions: Vec<LiveSessionV1>,
    pub coverage: GlobalChannelCoverageV1,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<LiveSnapshotQueryV1>,
}

impl LiveSnapshotV1 {
    pub(super) fn normalize(&mut self, subject: &str) -> Checked<()> {
        self.coverage.normalize(subject)?;
        if self.sessions.len() > MAX_SESSIONS {
            return reject("live session count exceeds 1000");
        }
        let channels: BTreeSet<&str> = self
            .coverage
            .requested_channel_ids
            .iter()
            .map(String::as_str)
            .collect();
        let statuses: BTreeSet<&str> = self
            .coverage
            .filters
            .statuses
            .iter()
            .map(String::as_str)
            .collect();
        let mut seen = BTreeSet::new();
        for session in &mut self.sessions {
            session.validate_identity(&channels, &statuses)?;
            session.validate_metadata()?;
            session.normalize_times()?;
            if !seen.insert(session.video_id.clone()) {
                return reject(format!("duplicate live video id {:?}", session.video_id));
            }
        }
        self.sessions
            .sort_by(|left, right| left.video_id.cmp(&right.video_id));
        Ok(())
    }

    pub(super) fn validate_query_proof(&mut self, input: &DecodeInput<'_>) -> Checked<()> {
        if input.contract_generation == LIVE_SNAPSHOT_METADATA_CONTRACT_GENERATION
            && self.query.is_some()
        {
            return reject("metadata-generation live snapshot cannot carry query proof");
        }
        if input.contract_generation != LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION {
            return Ok(());
        }
        let Some(query) = self.query.as_mut().filter(|query| {
            query.channel_id == input.subject_key
                && query.source == "streams"
                && query.page_count == 1
        }) else {
            return reject("live snapshot query proof is missing or invalid");
        };
        query.statuses.sort();
        if query.statuses != QUERY_STATUSES || query.statuses != self.coverage.filters.statuses {
            return reject("live snapshot coverage does not match streams query scope");
        }
        if input.completeness == Completeness::Complete
            && (!query.exhausted || query.access_restricted)
        {
            return reject("limited live snapshot cannot provide complete negative coverage");
        }
        Ok(())
    }

    pub(super) fn validate_schedule_observations(&self, input: &DecodeInput<'_>) -> Checked<()> {
        let slot = input.scheduled_for.utc();
        for session in &self.sessions {
            if let Some(observed) = session.schedule_observed_at {
                validate_schedule_observation(session, observed, slot, input.contract_generation)?;
            }
        }
        self.validate_relocated_observations(
            input.schedule_observed_at,
            slot,
            input.contract_generation,
        )
    }

    fn validate_relocated_observations(
        &self,
        relocated: &BTreeMap<String, Timestamp>,
        slot: Timestamp,
        contract_generation: i64,
    ) -> Checked<()> {
        for (video_id, observed) in relocated {
            let Some(session) = self
                .sessions
                .iter()
                .find(|session| &session.video_id == video_id)
            else {
                return reject(format!(
                    "schedule observation time for {video_id:?} has no session"
                ));
            };
            if session.schedule_observed_at.is_some() {
                return reject(format!(
                    "schedule observation time for {video_id:?} appears in both the payload and the envelope"
                ));
            }
            validate_schedule_observation(session, *observed, slot, contract_generation)?;
        }
        Ok(())
    }
}

impl LiveSessionV1 {
    fn validate_identity(
        &self,
        channels: &BTreeSet<&str>,
        statuses: &BTreeSet<&str>,
    ) -> Checked<()> {
        validate_identifier("live video id", &self.video_id, 128)?;
        validate_identifier("live channel id", &self.channel_id, 256)?;
        if !channels.contains(self.channel_id.as_str()) {
            return reject(format!(
                "live session channel {:?} is outside coverage",
                self.channel_id
            ));
        }
        if !SESSION_STATUSES.contains(&self.status.as_str()) {
            return reject(format!("unsupported live status {:?}", self.status));
        }
        if !statuses.contains(self.status.as_str()) {
            return reject(format!(
                "live session status {:?} is outside coverage",
                self.status
            ));
        }
        Ok(())
    }

    fn validate_metadata(&self) -> Checked<()> {
        validate_optional_text("live title", &self.title, 4096)?;
        validate_optional_text("live topic id", &self.topic_id, 512)?;
        if !self.thumbnail_url.is_empty() {
            validate_https_url("live thumbnail URL", &self.thumbnail_url)?;
        }
        Ok(())
    }

    fn normalize_times(&mut self) -> Checked<()> {
        normalize_optional_time(&mut self.scheduled_at)?;
        normalize_optional_time(&mut self.schedule_observed_at)?;
        normalize_optional_time(&mut self.started_at)?;
        normalize_optional_time(&mut self.ended_at)
    }
}

fn validate_schedule_observation(
    session: &LiveSessionV1,
    observed: Timestamp,
    slot: Timestamp,
    contract_generation: i64,
) -> Checked<()> {
    if contract_generation != LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION {
        return reject("only streams-query live snapshots can carry schedule observation times");
    }
    if session.status != "UPCOMING" || session.scheduled_at.is_none() {
        return reject("schedule observation time requires an upcoming scheduled time");
    }
    let oldest = slot.get() - LIVE_SCHEDULE_OBSERVATION_MAX_AGE;
    if observed >= slot || observed.get() < oldest {
        return reject(format!(
            "schedule observation time {} is outside the reuse window before {}",
            rfc3339::format(observed.get()),
            rfc3339::format(slot.get())
        ));
    }
    Ok(())
}
