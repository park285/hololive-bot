use std::time::{Duration, Instant};

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, Envelope, FailureClass, ObservationKind as Kind,
};

use super::{MAX_COLLECTION_LATENCY, MAX_PUBLISH_BATCH_SIZE, clamp_latency, invariant};
use crate::collecterr::CollectError;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOutput {
    observations: Vec<Envelope>,
    cursors: Vec<String>,
    latency: Duration,
}

impl RunOutput {
    pub fn new(observations: Vec<Envelope>, latency: Duration) -> Result<Self, CollectError> {
        if observations.len() > MAX_PUBLISH_BATCH_SIZE {
            return Err(CollectError::new(
                CollectionErrorCode::ResponseTooLarge,
                FailureClass::ResourceLimit,
                "observation batch exceeds publish limit",
            ));
        }
        if latency > MAX_COLLECTION_LATENCY {
            return Err(invariant("collection output is invalid"));
        }
        Ok(Self {
            observations,
            cursors: Vec::new(),
            latency,
        })
    }

    pub fn with_cursors(
        observations: Vec<Envelope>,
        cursors: Vec<String>,
        latency: Duration,
    ) -> Result<Self, CollectError> {
        if cursors.len() != observations.len() {
            return Err(invariant("collection output cursor count is invalid"));
        }
        let output = Self::new(observations, latency)?;
        Ok(Self { cursors, ..output })
    }

    pub fn from_envelopes(
        observations: Vec<Envelope>,
        started: Instant,
    ) -> Result<Self, CollectError> {
        Self::new(observations, clamp_latency(started))
    }

    pub fn observations(&self) -> &[Envelope] {
        &self.observations
    }

    pub fn into_observations(self) -> Vec<Envelope> {
        self.observations
    }

    pub const fn collection_latency(&self) -> Duration {
        self.latency
    }

    pub fn cursor(&self, index: usize) -> Option<&str> {
        self.cursors.get(index).map(String::as_str)
    }

    pub const fn is_empty(&self) -> bool {
        self.observations.is_empty()
    }

    pub const fn len(&self) -> usize {
        self.observations.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectResultKind {
    Complete,
    Partial,
}

impl CollectResultKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "COMPLETE",
            Self::Partial => "PARTIAL",
        }
    }
}

#[derive(Debug)]
pub struct PartialFailure {
    failed_kinds: Vec<Kind>,
    cause: CollectError,
}

impl PartialFailure {
    pub fn failed_kinds(&self) -> &[Kind] {
        &self.failed_kinds
    }

    pub const fn cause(&self) -> &CollectError {
        &self.cause
    }
}

#[derive(Debug)]
pub struct CollectResult {
    output: RunOutput,
    partial: Option<PartialFailure>,
}

impl CollectResult {
    pub const fn complete(output: RunOutput) -> Self {
        Self {
            output,
            partial: None,
        }
    }

    pub fn complete_from_envelopes(
        observations: Vec<Envelope>,
        started: Instant,
    ) -> Result<Self, CollectError> {
        RunOutput::from_envelopes(observations, started).map(Self::complete)
    }

    pub fn partial(
        output: RunOutput,
        cause: CollectError,
        failed_kinds: &[Kind],
    ) -> Result<Self, CollectError> {
        if output.is_empty() || failed_kinds.is_empty() {
            return Err(invariant("partial result is incomplete"));
        }
        if !partial_failure_class_allowed(cause.class()) {
            return Err(invariant("partial result failure class is not allowed"));
        }
        let mut failed = failed_kinds.to_vec();
        failed.sort_unstable_by_key(|kind| kind.as_str());
        failed.dedup();
        let overlap = output
            .observations
            .iter()
            .any(|envelope| failed.contains(&envelope.observation_kind));
        if overlap {
            return Err(invariant("partial result failed and emitted kinds overlap"));
        }
        Ok(Self {
            output,
            partial: Some(PartialFailure {
                failed_kinds: failed,
                cause,
            }),
        })
    }

    pub const fn kind(&self) -> CollectResultKind {
        if self.partial.is_some() {
            CollectResultKind::Partial
        } else {
            CollectResultKind::Complete
        }
    }

    pub const fn output(&self) -> &RunOutput {
        &self.output
    }

    pub const fn partial_failure(&self) -> Option<&PartialFailure> {
        self.partial.as_ref()
    }

    pub fn into_parts(self) -> (RunOutput, Option<PartialFailure>) {
        (self.output, self.partial)
    }
}

pub const fn partial_failure_class_allowed(class: FailureClass) -> bool {
    matches!(
        class,
        FailureClass::Transient
            | FailureClass::Timeout
            | FailureClass::Cooldown
            | FailureClass::ResourceLimit
    )
}
