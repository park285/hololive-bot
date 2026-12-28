use std::sync::Arc;

use hololive_collector_core::collecterr::{CollectError, OperationCode};
use hololive_collector_core::collection::{JobKind, Revoked};
use hololive_collector_lease::{CandidatePage, CandidateRequest};
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use time::OffsetDateTime;
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_util::sync::CancellationToken;

use super::cycle::{Cycle, Halt};
use super::polls::Observed;
use super::{CandidateSource, Scheduler, lock};
use crate::runtime::{Registered, RunError, lease_cause};

#[derive(Debug)]
pub(super) enum DiscoveryError {
    Lease(hololive_collector_lease::Error),
    Timeout,
    Cancelled,
}

impl DiscoveryError {
    const fn local(&self) -> bool {
        matches!(
            self,
            Self::Lease(hololive_collector_lease::Error::CandidateContract(_))
        )
    }

    const fn superseded(&self) -> bool {
        matches!(
            self,
            Self::Lease(error) if matches!(
                error.revoked(),
                Some(Revoked::ProjectionStale | Revoked::TargetDisabled)
            )
        )
    }

    fn cause(&self) -> CollectError {
        match self {
            Self::Lease(error) => lease_cause(error),
            Self::Timeout => CollectError::new(
                CollectionErrorCode::CollectionTimeout,
                FailureClass::Timeout,
                "candidate query deadline exceeded",
            ),
            Self::Cancelled => RunError::Cancelled.cause(),
        }
    }
}

struct Scan<'a> {
    generation: i64,
    started: OffsetDateTime,
    runners: &'a [Registered],
}

type Failures = Vec<(JobKind, DiscoveryError)>;

impl<S: CandidateSource> Scheduler<S> {
    pub(super) async fn discover(self: Arc<Self>, stop: CancellationToken) {
        let mut ticker = interval(self.config.poll_cadence);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => return,
                _ = ticker.tick() => self.discover_once(&stop).await,
            }
        }
    }

    pub(in crate::runtime) async fn discover_once(&self, stop: &CancellationToken) {
        if stop.is_cancelled() {
            return;
        }
        let started = OffsetDateTime::now_utc();
        let Some(cycle) = self.begin_cycle() else {
            self.executor.observers().metrics.discovery_cycle(false);
            return;
        };
        let generation = match self.generation(stop).await {
            Ok(generation) => generation,
            Err(error) => return self.fail_cycle(&error, stop),
        };
        lock(&self.discovery).polls.set_projection(generation);
        self.recover([None]);
        let scan = Scan {
            generation,
            started,
            runners: self.executor.registry().runners(),
        };
        self.scan(cycle, &scan, stop).await;
    }

    fn begin_cycle(&self) -> Option<(usize, super::queue::Room)> {
        let mut discovery = lock(&self.discovery);
        discovery.polls.snapshot();
        let cursor = discovery.cursor;
        let room = self.queue.room();
        discovery.discovered = 0;
        discovery.queue_full = room.free == 0;
        discovery.truncated = false;
        (room.free > 0).then_some((cursor, room))
    }

    async fn generation(&self, stop: &CancellationToken) -> Result<i64, DiscoveryError> {
        let current = timeout(self.config.db_timeout, self.source.current_generation());
        tokio::select! {
            biased;
            () = stop.cancelled() => Err(DiscoveryError::Cancelled),
            result = current => result
                .map_err(|_| DiscoveryError::Timeout)?
                .map_err(DiscoveryError::Lease),
        }
    }

    fn fail_cycle(&self, error: &DiscoveryError, stop: &CancellationToken) {
        self.executor
            .observers()
            .metrics
            .discovery_cycle(!error.superseded());
        self.report_failure(None, error, stop);
    }

    async fn scan(
        &self,
        (cursor, room): (usize, super::queue::Room),
        scan: &Scan<'_>,
        stop: &CancellationToken,
    ) {
        let metrics = &self.executor.observers().metrics;
        if scan.runners.is_empty() {
            metrics.discovery_cycle(false);
            return;
        }
        let total = scan.runners.len();
        let mut cycle = Cycle::new(cursor % total, total, self.config.acquisition_batch, room);
        let failures = self.run_cycle(&mut cycle, scan, stop).await;
        self.record_cycle(&cycle);
        let mut failed = false;
        for (kind, error) in &failures {
            failed |= !error.superseded();
            self.report_failure(Some(*kind), error, stop);
        }
        let succeeded = cycle
            .outcome
            .succeeded
            .iter()
            .map(|&index| Some(scan.runners[index].job()));
        self.recover(succeeded);
        metrics.discovery_cycle(failed);
    }

    async fn run_cycle(
        &self,
        cycle: &mut Cycle,
        scan: &Scan<'_>,
        stop: &CancellationToken,
    ) -> Failures {
        let mut failures = Vec::new();
        for index in 0..cycle.total() {
            if !cycle.visit() {
                break;
            }
            let kind = scan.runners[cycle.runner(index)].job();
            if lock(&self.discovery).polls.skip(kind, scan.started) {
                continue;
            }
            let limit = cycle.limit(index);
            let request = CandidateRequest {
                generation: scan.generation,
                kind,
                excluded: &cycle.excluded,
                limit,
            };
            let halted = match self.poll(&request, scan.started, stop).await {
                Ok(page) => cycle.apply(index, &page, |spec| self.enqueue(spec, stop)),
                Err(error) => {
                    let halted = cycle.fail(error.local());
                    failures.push((kind, error));
                    halted
                }
            };
            if halted {
                break;
            }
        }
        failures
    }

    async fn poll(
        &self,
        request: &CandidateRequest<'_>,
        started: OffsetDateTime,
        stop: &CancellationToken,
    ) -> Result<CandidatePage, DiscoveryError> {
        let revision = lock(&self.discovery).polls.revision(request.kind);
        let page = self.query(request, stop).await;
        lock(&self.discovery).polls.observe(&Observed {
            kind: request.kind,
            generation: request.generation,
            revision,
            started,
            page: page.as_ref().ok(),
            limit: request.limit,
        });
        page
    }

    async fn query(
        &self,
        request: &CandidateRequest<'_>,
        stop: &CancellationToken,
    ) -> Result<CandidatePage, DiscoveryError> {
        let candidates = timeout(self.config.db_timeout, self.source.candidates(request));
        tokio::select! {
            biased;
            () = stop.cancelled() => Err(DiscoveryError::Cancelled),
            result = candidates => result
                .map_err(|_| DiscoveryError::Timeout)?
                .map_err(DiscoveryError::Lease),
        }
    }

    fn record_cycle(&self, cycle: &Cycle) {
        let mut discovery = lock(&self.discovery);
        discovery.discovered = cycle.outcome.discovered;
        discovery.queue_full = cycle.outcome.halt == Some(Halt::Full);
        discovery.truncated = cycle.outcome.truncated;
        discovery.cursor = cycle.next_cursor();
    }

    fn report_failure(
        &self,
        scope: Option<JobKind>,
        error: &DiscoveryError,
        stop: &CancellationToken,
    ) {
        if error.superseded() {
            return;
        }
        let cause = error.cause();
        let diagnostic = cause.diagnostic();
        let class = diagnostic.class();
        let provider = scope.map(|kind| kind.provider().as_str());
        let job_kind = scope.map(|value| value.into_str());
        let code = OperationCode::CandidateLoadFailed.into_str();
        if stop.is_cancelled() && class == FailureClass::Canceled {
            tracing::info!(
                provider,
                job_kind,
                phase = "candidate_load",
                error_code = code,
                error_class = class.into_str(),
                error_detail = diagnostic.detail(),
                "YouTube collection candidate discovery canceled by shutdown"
            );
            return;
        }
        let decision = lock(&self.discovery)
            .streaks
            .observe(scope, OffsetDateTime::now_utc());
        if decision.emit {
            tracing::warn!(
                provider, job_kind, phase = "candidate_load", error_code = code,
                error_class = class.into_str(), error_detail = diagnostic.detail(),
                since = %decision.since, suppressed_cycles = decision.suppressed,
                "YouTube collection candidate discovery failed"
            );
        }
    }

    fn recover(&self, scopes: impl IntoIterator<Item = Option<JobKind>>) {
        let now = OffsetDateTime::now_utc();
        let recovered = lock(&self.discovery).streaks.recover(scopes);
        for (scope, streak) in recovered {
            tracing::info!(
                provider = scope.map(|kind| kind.provider().as_str()),
                job_kind = scope.map(|value| value.into_str()),
                failed_for = %(now - streak.since),
                failed_cycles = streak.failures,
                suppressed_cycles = streak.suppressed,
                "YouTube collection candidate discovery recovered"
            );
        }
    }
}
