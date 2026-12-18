use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::{CollectResult, JobKind, JobRunner, RunInput};

use crate::runtime::{
    Collector, ExecutionProfile, ProfileError, ProfileInput, Registered, Registry, RegistryError,
};

struct Stub(JobKind);

impl JobRunner for Stub {
    fn job(&self) -> JobKind {
        self.0
    }

    fn collect(
        &self,
        _: &RunInput,
    ) -> impl Future<Output = Result<CollectResult, CollectError>> + Send {
        std::future::ready(Err(CollectError::unclassified("stub")))
    }
}

fn runners(kinds: &[JobKind]) -> Vec<Arc<dyn Collector>> {
    kinds
        .iter()
        .map(|&kind| Arc::new(Stub(kind)) as Arc<dyn Collector>)
        .collect()
}

fn profile(job: JobKind) -> Result<ExecutionProfile, ProfileError> {
    let max_calls = JobKind::ALL
        .iter()
        .position(|kind| *kind == job)
        .unwrap_or(0)
        + 1;
    ExecutionProfile::new(ProfileInput {
        max_calls,
        request_timeout: Duration::from_secs(1),
        rate_interval: Duration::ZERO,
        inflight: 1,
        overhead: Duration::from_secs(1),
    })
}

#[test]
fn the_registry_covers_every_job_contract_exactly_once_in_order() {
    let mut order = JobKind::ALL;
    order.reverse();
    let registry = Registry::new(runners(&order), profile).expect("registry");
    let jobs: Vec<JobKind> = registry.runners().iter().map(Registered::job).collect();
    assert_eq!(jobs, order);
    let content = registry.lookup(JobKind::YoutubejsContent).expect("content");
    assert_eq!(content.contract().kind(), JobKind::YoutubejsContent);
    assert_eq!(
        Some(content.profile()),
        profile(JobKind::YoutubejsContent).ok()
    );
}

#[test]
fn incomplete_duplicate_or_unprofiled_registrations_fail() {
    let mut duplicate = JobKind::ALL.to_vec();
    duplicate.push(JobKind::HolodexLive);
    let refused = |job| {
        if job == JobKind::OfficialSchedule {
            Err(ProfileError::Overflow)
        } else {
            profile(job)
        }
    };
    let cases = [
        (
            Registry::new(runners(&JobKind::ALL[1..]), profile),
            RegistryError::Incomplete,
        ),
        (
            Registry::new(runners(&duplicate), profile),
            RegistryError::Duplicate(JobKind::HolodexLive),
        ),
        (
            Registry::new(runners(&JobKind::ALL), refused),
            RegistryError::Profile {
                job: JobKind::OfficialSchedule,
                error: ProfileError::Overflow,
            },
        ),
    ];
    for (result, want) in cases {
        assert_eq!(result.err(), Some(want));
    }
}
