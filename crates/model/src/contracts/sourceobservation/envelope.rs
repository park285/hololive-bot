#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use hololive_shared::rfc3339::Timestamp;
use serde::Serialize;

use super::error::{Checked, ObservationError, reject};
use super::livecheck::{
    VIDEO_LIFECYCLE_CONTRACT_GENERATION, VIDEO_LIFECYCLE_SCHEMA_VERSION,
    validate_live_check_envelope,
};
use super::model::{
    Completeness, Continuity, LeaseProof, ObservationKind, Provider, SCHEMA_VERSION_V1,
};
use super::payload::{Canonical, DecodeInput, canonical_json, canonical_payload_and_scope};
use super::text::{sha256_hex, valid_sha256_hex, validate_bounded_text};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    pub provider: Provider,
    pub observation_kind: ObservationKind,
    pub subject_key: String,
    pub observation_key: String,
    pub schema_version: i16,
    pub contract_generation: i64,
    pub scheduled_for: Timestamp,
    pub observed_at: Timestamp,
    pub source_event_at: Option<Timestamp>,
    pub scope_sha256: String,
    pub completeness: Completeness,
    pub continuity: Continuity,
    pub payload: String,
    pub schedule_observed_at: BTreeMap<String, Timestamp>,
    pub payload_sha256: String,
    pub evidence_sha256: String,
    pub collector_instance: String,
    pub lease: LeaseProof,
}

#[derive(Serialize)]
struct SnapshotIdentity<'a> {
    provider: Provider,
    kind: ObservationKind,
    subject_key: &'a str,
    scope_sha256: &'a str,
    scheduled_for: Timestamp,
}

#[derive(Serialize)]
struct EvidenceDigest<'a> {
    provider: Provider,
    observation_kind: ObservationKind,
    subject_key: &'a str,
    observation_key: &'a str,
    schema_version: i16,
    contract_generation: i64,
    scheduled_for: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_event_at: Option<Timestamp>,
    scope_sha256: &'a str,
    completeness: Completeness,
    continuity: Continuity,
    payload_sha256: &'a str,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    schedule_observed_at: BTreeMap<&'a str, Timestamp>,
}

impl Envelope {
    pub fn prepare(mut self) -> Result<Self, ObservationError> {
        let canonical = self.canonical()?;
        self.scheduled_for = self.scheduled_for.utc();
        self.observed_at = self.observed_at.utc();
        self.source_event_at = self.source_event_at.map(Timestamp::utc);
        self.lease.scheduled_for = self.lease.scheduled_for.utc();
        for at in self.schedule_observed_at.values_mut() {
            *at = at.utc();
        }
        self.scope_sha256 = sha256_hex(canonical.scope.as_bytes());
        self.payload_sha256 = sha256_hex(canonical.payload.as_bytes());
        self.payload = canonical.payload;
        self.observation_key = self.expected_observation_key()?;
        self.evidence_sha256 = self.expected_evidence_sha256()?;
        self.validate_structure()?;
        Ok(self)
    }

    pub fn validate_prepared(&self) -> Result<(), ObservationError> {
        self.validate_structure()?;
        if sha256_hex(self.payload.as_bytes()) != self.payload_sha256 {
            return reject(
                "validate source observation envelope: payload bytes do not match payload sha256",
            );
        }
        Ok(())
    }

    pub fn validate_and_canonical_payload(&self) -> Result<String, ObservationError> {
        self.validate_structure()?;
        let canonical = self.canonical()?;
        if sha256_hex(canonical.scope.as_bytes()) != self.scope_sha256 {
            return reject("validate source observation envelope: scope sha256 mismatch");
        }
        if sha256_hex(canonical.payload.as_bytes()) != self.payload_sha256 {
            return reject("validate source observation envelope: payload sha256 mismatch");
        }
        if self.expected_observation_key()? != self.observation_key {
            return reject("validate source observation envelope: observation key mismatch");
        }
        if self.expected_evidence_sha256()? != self.evidence_sha256 {
            return reject("validate source observation envelope: evidence sha256 mismatch");
        }
        Ok(canonical.payload)
    }

    fn canonical(&self) -> Checked<Canonical> {
        let input = DecodeInput {
            kind: self.observation_kind,
            subject_key: &self.subject_key,
            completeness: self.completeness,
            contract_generation: self.contract_generation,
            scheduled_for: self.scheduled_for,
            observed_at: self.observed_at,
            schema_version: self.schema_version,
            schedule_observed_at: &self.schedule_observed_at,
        };
        canonical_payload_and_scope(&self.payload, &input)
    }

    fn expected_observation_key(&self) -> Checked<String> {
        let identity = SnapshotIdentity {
            provider: self.provider,
            kind: self.observation_kind,
            subject_key: &self.subject_key,
            scope_sha256: &self.scope_sha256,
            scheduled_for: self.scheduled_for.utc(),
        };
        Ok(sha256_hex(canonical_json(&identity)?.as_bytes()))
    }

    fn expected_evidence_sha256(&self) -> Checked<String> {
        let digest = EvidenceDigest {
            provider: self.provider,
            observation_kind: self.observation_kind,
            subject_key: &self.subject_key,
            observation_key: &self.observation_key,
            schema_version: self.schema_version,
            contract_generation: self.contract_generation,
            scheduled_for: self.scheduled_for.utc(),
            source_event_at: self.source_event_at.map(Timestamp::utc),
            scope_sha256: &self.scope_sha256,
            completeness: self.completeness,
            continuity: self.continuity,
            payload_sha256: &self.payload_sha256,
            schedule_observed_at: self
                .schedule_observed_at
                .iter()
                .map(|(video_id, at)| (video_id.as_str(), at.utc()))
                .collect(),
        };
        Ok(sha256_hex(canonical_json(&digest)?.as_bytes()))
    }

    fn validate_structure(&self) -> Checked<()> {
        self.validate_identity()?;
        self.validate_clock()?;
        self.lease.validate(self.scheduled_for)?;
        validate_bounded_text("collector instance", &self.collector_instance, 128)?;
        let digests = [
            ("scope sha256", &self.scope_sha256),
            ("payload sha256", &self.payload_sha256),
            ("evidence sha256", &self.evidence_sha256),
        ];
        if let Some((name, _)) = digests.iter().find(|(_, value)| !valid_sha256_hex(value)) {
            return reject(format!(
                "validate source observation envelope: {name} must be 64 lowercase hexadecimal characters"
            ));
        }
        Ok(())
    }

    fn validate_identity(&self) -> Checked<()> {
        validate_live_check_envelope(self.provider, self.observation_kind, self.continuity)?;
        validate_bounded_text("subject key", &self.subject_key, 256)?;
        validate_bounded_text("observation key", &self.observation_key, 512)?;
        let lifecycle = self.observation_kind == ObservationKind::VideoLiveCheck
            && self.schema_version == VIDEO_LIFECYCLE_SCHEMA_VERSION
            && self.contract_generation == VIDEO_LIFECYCLE_CONTRACT_GENERATION;
        if self.schema_version != SCHEMA_VERSION_V1 && !lifecycle {
            return reject(format!(
                "validate source observation envelope: unsupported schema version {}",
                self.schema_version
            ));
        }
        if self.contract_generation <= 0 {
            return reject(
                "validate source observation envelope: contract generation must be positive",
            );
        }
        Ok(())
    }

    fn validate_clock(&self) -> Checked<()> {
        if self.scheduled_for.is_zero() || self.observed_at.is_zero() {
            return reject(
                "validate source observation envelope: scheduled for and observed at must be non-zero",
            );
        }
        match self.source_event_at {
            Some(at) if at.is_zero() => reject(
                "validate source observation envelope: source event at must not point to zero time",
            ),
            Some(_) if !self.observation_kind.allows_source_event_time() => reject(
                "validate source observation envelope: observation kind does not allow source event time",
            ),
            _ => Ok(()),
        }
    }
}
