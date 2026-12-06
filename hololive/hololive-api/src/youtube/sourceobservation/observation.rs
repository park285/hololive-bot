use std::collections::BTreeMap;
use std::time::SystemTime;

use hololive_shared::contracts::sourceobservation::{
    Completeness, Continuity, DEFAULT_MAX_SOURCE_EVENT_FUTURE_SKEW, Envelope, LeaseProof,
    ObservationClock, ObservationKind, Provider, canonicalize_json, sha256_hex,
};
use hololive_shared::postgres::{FromSql, Json, Querier, Row, Statement};
use hololive_shared::rfc3339::Timestamp;
use serde::de::value::{Error as VocabularyError, StrDeserializer};
use serde::de::{DeserializeOwned, IntoDeserializer};
use serde_json::value::RawValue;

use super::error::Error;
use super::types::{Claim, ContractVersion};
use crate::youtube::model;

const LOCK_CLAIM: Statement = Statement::asset(include_str!("queries/lock_claim.sql"));
const ACTION: &str = "finalize source observation: lock claim";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub id: i64,
    pub envelope: Envelope,
    pub received_at: SystemTime,
    pub attempt_count: i16,
    pub lease_owner: String,
    pub lease_token: String,
    pub lease_expires_at: SystemTime,
    pub effective_at: SystemTime,
    pub source_event_fallback: bool,
}

impl Observation {
    pub const fn kind(&self) -> ObservationKind {
        self.envelope.observation_kind
    }

    pub const fn provider(&self) -> Provider {
        self.envelope.provider
    }

    pub fn subject_key(&self) -> &str {
        &self.envelope.subject_key
    }

    pub fn payload(&self) -> &str {
        &self.envelope.payload
    }

    pub fn scheduled_for(&self) -> SystemTime {
        model::system_time(self.envelope.scheduled_for)
    }

    pub(super) const fn contract_version(&self) -> ContractVersion {
        ContractVersion {
            provider: self.envelope.provider,
            kind: self.envelope.observation_kind,
            schema: self.envelope.schema_version,
            generation: self.envelope.contract_generation,
        }
    }
}

pub(super) enum Vocabulary {
    Known(Box<Observation>),
    UnknownContract(String),
    UnknownShape(ContractVersion, String),
}

pub(super) struct Locked {
    pub id: i64,
    pub lease_token: String,
    pub replay_epoch_rejected: bool,
    pub effective_at: SystemTime,
    pub source_event_fallback: bool,
    pub vocabulary: Vocabulary,
}

pub(super) async fn lock_claim(querier: &impl Querier, claim: &Claim) -> Result<Locked, Error> {
    querier
        .query_opt(&LOCK_CLAIM, &[&claim.observation_id, &claim.lease_token])
        .await
        .map_err(Error::query(ACTION))?
        .ok_or(Error::ClaimLost)
        .and_then(|row| Columns(&row).locked())
}

struct Columns<'a>(&'a Row);

struct Clock {
    scheduled_for: Timestamp,
    observed_at: Timestamp,
    source_event_at: Option<Timestamp>,
    received_at: Timestamp,
}

struct Loaded {
    clock: Clock,
    effective_at: SystemTime,
    source_event_fallback: bool,
}

type ScheduleObservedAt = Option<Json<BTreeMap<String, Timestamp>>>;

impl Columns<'_> {
    fn get<'b, T: FromSql<'b>>(&'b self, index: usize) -> Result<T, Error> {
        super::column(self.0, index, ACTION)
    }

    fn time(&self, index: usize, field: &'static str) -> Result<Timestamp, Error> {
        model::timestamp(self.get(index)?).ok_or(Error::TimestampRange(field))
    }

    fn clock(&self) -> Result<Clock, Error> {
        let source_event_at: Option<SystemTime> = self.get(9)?;
        Ok(Clock {
            scheduled_for: self.time(7, "scheduled_for")?,
            observed_at: self.time(8, "observed_at")?,
            source_event_at: source_event_at
                .map(|at| model::timestamp(at).ok_or(Error::TimestampRange("source_event_at")))
                .transpose()?,
            received_at: self.time(10, "received_at")?,
        })
    }

    fn locked(&self) -> Result<Locked, Error> {
        let clock = self.clock()?;
        let provider: String = self.get(1)?;
        let kind: String = self.get(2)?;
        let parsed_kind = vocabulary::<ObservationKind>(&kind);
        let (effective_at, source_event_fallback) = parsed_kind.map_or_else(
            || (clock.scheduled_for.utc(), clock.source_event_at.is_some()),
            |kind| {
                ObservationClock {
                    kind,
                    scheduled_for: clock.scheduled_for,
                    source_event_at: clock.source_event_at,
                    received_at: clock.received_at,
                }
                .effective_at(DEFAULT_MAX_SOURCE_EVENT_FUTURE_SKEW)
            },
        );
        let payload = self.stored_payload()?;
        let loaded = Loaded {
            clock,
            effective_at: model::system_time(effective_at),
            source_event_fallback,
        };
        let vocabulary = match (vocabulary::<Provider>(&provider), parsed_kind) {
            (Some(provider), Some(kind)) => self.shaped((provider, kind), payload, &loaded)?,
            _ => Vocabulary::UnknownContract(format!(
                "provider={provider} kind={kind} schema={} generation={}",
                self.get::<i16>(5)?,
                self.get::<i64>(6)?
            )),
        };
        Ok(Locked {
            id: self.get(0)?,
            lease_token: self.get(25)?,
            replay_epoch_rejected: self.get(27)?,
            effective_at: model::system_time(effective_at),
            source_event_fallback,
            vocabulary,
        })
    }

    fn stored_payload(&self) -> Result<String, Error> {
        let payload: Option<Json<Box<RawValue>>> = self.get(14)?;
        let digest: Option<String> = self.get(16)?;
        let (Some(Json(payload)), Some(digest)) = (payload, digest) else {
            return Err(Error::PayloadCorrupt);
        };
        let payload = payload.get();
        if payload.is_empty() || digest.len() != 64 {
            return Err(Error::PayloadCorrupt);
        }
        let canonical = canonicalize_json(payload.as_bytes()).map_err(|_| Error::PayloadCorrupt)?;
        if sha256_hex(canonical.as_bytes()) != digest {
            return Err(Error::PayloadCorrupt);
        }
        Ok(payload.to_owned())
    }

    fn shaped(
        &self,
        (provider, kind): (Provider, ObservationKind),
        payload: String,
        loaded: &Loaded,
    ) -> Result<Vocabulary, Error> {
        let clock = &loaded.clock;
        let schema_version: i16 = self.get(5)?;
        let contract_generation: i64 = self.get(6)?;
        let completeness: String = self.get(12)?;
        let continuity: String = self.get(13)?;
        let (Some(completeness), Some(continuity)) = (
            vocabulary::<Completeness>(&completeness),
            vocabulary::<Continuity>(&continuity),
        ) else {
            let version = ContractVersion {
                provider,
                kind,
                schema: schema_version,
                generation: contract_generation,
            };
            return Ok(Vocabulary::UnknownShape(
                version,
                format!(
                    "validate source observation envelope: unknown completeness {completeness:?} or continuity {continuity:?}"
                ),
            ));
        };
        let envelope = Envelope {
            provider,
            observation_kind: kind,
            subject_key: self.get(3)?,
            observation_key: self.get(4)?,
            schema_version,
            contract_generation,
            scheduled_for: clock.scheduled_for,
            observed_at: clock.observed_at,
            source_event_at: clock.source_event_at,
            scope_sha256: self.get(11)?,
            completeness,
            continuity,
            payload,
            schedule_observed_at: self.schedule_observed_at()?,
            payload_sha256: self.get(16)?,
            evidence_sha256: self.get(17)?,
            collector_instance: self.get(18)?,
            lease: self.lease(clock.scheduled_for)?,
        };
        Ok(Vocabulary::Known(Box::new(
            self.observation(envelope, loaded)?,
        )))
    }

    fn schedule_observed_at(&self) -> Result<BTreeMap<String, Timestamp>, Error> {
        let value: ScheduleObservedAt = self.get(15)?;
        Ok(value.map_or_else(BTreeMap::new, |Json(map)| map))
    }

    fn lease(&self, scheduled_for: Timestamp) -> Result<LeaseProof, Error> {
        Ok(LeaseProof {
            job_key: self.get(19)?,
            collection_job_kind: self.get(20)?,
            owner_instance: self.get(18)?,
            fence_epoch: self.get(21)?,
            projection_generation: self.get(22)?,
            scheduled_for,
        })
    }

    fn observation(&self, envelope: Envelope, loaded: &Loaded) -> Result<Observation, Error> {
        Ok(Observation {
            id: self.get(0)?,
            envelope,
            received_at: model::system_time(loaded.clock.received_at),
            attempt_count: self.get(23)?,
            lease_owner: self.get(24)?,
            lease_token: self.get(25)?,
            lease_expires_at: self.get(26)?,
            effective_at: loaded.effective_at,
            source_event_fallback: loaded.source_event_fallback,
        })
    }
}

pub(super) fn vocabulary<T: DeserializeOwned>(text: &str) -> Option<T> {
    let deserializer: StrDeserializer<'_, VocabularyError> = text.into_deserializer();
    T::deserialize(deserializer).ok()
}
