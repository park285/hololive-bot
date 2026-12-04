use std::collections::BTreeMap;
use std::future::Future;

use tokio::time::Instant;

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, LIVE_SNAPSHOT_METADATA_CONTRACT_GENERATION,
    LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION, LeaseProof, ObservationKind as Kind, Provider,
};

use super::{
    CollectResult, JobClass, JobContract, JobKind, JobMembership, TargetSnapshot, invariant,
};
use crate::collecterr::CollectError;

pub trait JobRunner: Send + Sync {
    fn job(&self) -> JobKind;

    fn collect(
        &self,
        input: &RunInput,
    ) -> impl Future<Output = Result<CollectResult, CollectError>> + Send;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContractSnapshot {
    generations: BTreeMap<Kind, i64>,
}

impl ContractSnapshot {
    pub fn new(required: &[Kind], values: &BTreeMap<Kind, i64>) -> Result<Self, CollectError> {
        let mut generations = BTreeMap::new();
        for &kind in required {
            let generation = values.get(&kind).copied().unwrap_or_default();
            if generations.contains_key(&kind) {
                return Err(CollectError::unclassified(format!(
                    "build contract snapshot: duplicate observation kind {:?}",
                    kind.as_str()
                )));
            }
            if generation <= 0 {
                return Err(CollectError::unclassified(format!(
                    "build contract snapshot: generation is missing for {:?}",
                    kind.as_str()
                )));
            }
            generations.insert(kind, generation);
        }
        Ok(Self { generations })
    }

    pub fn generation(&self, kind: Kind) -> Result<i64, CollectError> {
        self.generations
            .get(&kind)
            .copied()
            .ok_or_else(|| invariant("observation contract generation is missing"))
    }

    pub fn validate_kinds(&self, kinds: &[Kind]) -> Result<(), CollectError> {
        kinds
            .iter()
            .try_for_each(|&kind| self.generation(kind).map(drop))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunPlan {
    pub job: JobKind,
    pub subject: String,
    pub lease: LeaseProof,
    pub contracts: ContractSnapshot,
    pub targets: TargetSnapshot,
    pub max_pages: usize,
    pub max_success_response_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunInput {
    plan: RunPlan,
    deadline: Option<Instant>,
}

const INVALID_RUN_INPUT: &str = "collection run input is invalid";

impl RunInput {
    pub fn new(plan: RunPlan) -> Result<Self, CollectError> {
        let job = plan.job.contract();
        if plan.lease.collection_job_kind != job.kind().as_str()
            || plan.max_pages == 0
            || plan.max_success_response_bytes == 0
        {
            return Err(invariant(INVALID_RUN_INPUT));
        }
        plan.contracts.validate_kinds(job.emissions())?;
        if plan.targets.generation() != plan.lease.projection_generation
            || plan.targets.membership() != job.membership()
        {
            return Err(invariant(
                "collection target snapshot identity does not match",
            ));
        }
        if subject_mismatch(job, &plan.subject, &plan.targets) {
            return Err(invariant("collection run subject does not match"));
        }
        plan.targets.validate_requested(job.requested_kinds())?;
        Ok(Self {
            plan,
            deadline: None,
        })
    }

    #[must_use]
    pub const fn with_deadline(mut self, deadline: Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }

    pub const fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub const fn job(&self) -> &'static JobContract {
        self.plan.job.contract()
    }

    pub fn subject(&self) -> &str {
        &self.plan.subject
    }

    pub const fn lease(&self) -> &LeaseProof {
        &self.plan.lease
    }

    pub const fn max_pages(&self) -> usize {
        self.plan.max_pages
    }

    pub const fn max_success_response_bytes(&self) -> usize {
        self.plan.max_success_response_bytes
    }

    pub fn generation(&self, kind: Kind) -> Result<i64, CollectError> {
        self.plan.contracts.generation(kind)
    }

    pub fn require_live_snapshot_metadata_generation(&self) -> Result<(), CollectError> {
        let generation = self.generation(Kind::LiveSnapshot)?;
        let expected = match self.job().provider() {
            Provider::YouTubeJs => LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION,
            Provider::Holodex => LIVE_SNAPSHOT_METADATA_CONTRACT_GENERATION,
            Provider::HololiveOfficial => {
                return Err(configuration("live snapshot provider is unsupported"));
            }
        };
        if generation != expected {
            return Err(configuration(&format!(
                "live snapshot contract generation {generation} is unsupported; collector emits generation {expected}"
            )));
        }
        Ok(())
    }

    pub fn allows(&self, kind: Kind, subject: &str) -> Result<bool, CollectError> {
        if subject.is_empty() {
            return Err(invariant("collection target lookup is invalid"));
        }
        if !self.job().emits(kind) {
            return Err(invariant("runner requested non-emission kind"));
        }
        self.plan.targets.allows(kind, subject)
    }

    pub fn roster(&self, kind: Kind) -> Result<&[String], CollectError> {
        if !self.job().uses_roster(kind) {
            return Err(invariant("runner requested non-roster kind"));
        }
        self.plan.targets.roster(kind)
    }
}

fn subject_mismatch(job: &JobContract, subject: &str, targets: &TargetSnapshot) -> bool {
    if job.class() == JobClass::Global && Some(subject) != job.lease_subject() {
        return true;
    }
    job.membership() == JobMembership::ExactSubject && Some(subject) != targets.exact_subject()
}

fn configuration(message: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::Configuration,
        FailureClass::Configuration,
        message,
    )
}
