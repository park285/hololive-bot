use std::sync::Arc;
use std::time::Duration;

use hololive_alarm_core::config::AlarmDispatchPolicy;
use hololive_alarm_core::kv::Kv;
use hololive_alarm_core::ledger::{
    self, Admitted, Claim, Draft, Drained, Failure, Miss, Reason, Requeue, Route, SendRequest,
    StoredError, Terminal, Unreleased, Worker,
};
use thiserror::Error;

use hololive_shared::kakaobot;
use hololive_shared::metrics::Families;
use hololive_shared::privacylog;
use hololive_store::iris::{self, FIRST_CHECK_DELAY, Outcome, Prepared, Sender};
use hololive_store::kakaoroom::RoomLister;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use workercontract::{AttemptOutcome, Counters, ExecutorTracker};

use crate::maintenance::Recovery;
use crate::render::{Members, Renderer};

mod cause;
#[cfg(any(test, feature = "test-support"))]
pub mod fake_iris;
mod group;
mod idle;
mod metrics;
mod plan;
#[cfg(test)]
pub(crate) mod tests;

use cause::{CODE_UNKNOWN, Cause};
use group::Group;
use idle::{Idle, Woken, pause};
use metrics::Metrics;
use plan::Plan;

const STATE_TIMEOUT: Duration = Duration::from_secs(5);
const PRE_SEND_RETRY: Duration = Duration::from_secs(5);
const ERROR_PAUSE: Duration = Duration::from_secs(1);
const YIELD_PAUSE: Duration = Duration::from_millis(10);

#[derive(Debug, Error)]
pub enum Error {
    #[error("drain alarm dispatch batch: {0}")]
    Drain(#[source] ledger::Error),
    #[error("{step}: {source}")]
    State {
        step: &'static str,
        #[source]
        source: ledger::Error,
    },
    #[error("{}", format_route(.source, .unreleased.as_ref()))]
    Route {
        #[source]
        source: ledger::Error,
        unreleased: Option<Unreleased>,
    },
    #[error("{source}: fallback requeue: {fallback}")]
    Fallback {
        #[source]
        source: ledger::Error,
        fallback: Box<ledger::Error>,
    },
    #[error("release alarm dispatch dlq claim keys: {0}")]
    Release(Unreleased),
}

fn format_route(source: &ledger::Error, unreleased: Option<&Unreleased>) -> String {
    match unreleased {
        None => format!("route alarm dispatch failure: {source}"),
        Some(unreleased) => {
            format!("{source}: release alarm dispatch dlq claim keys: {unreleased}")
        }
    }
}

fn state(step: &'static str) -> impl FnOnce(ledger::Error) -> Error {
    move |source| Error::State { step, source }
}

pub struct Parts<L, K> {
    pub worker: Worker,
    pub sender: Sender<L>,
    pub renderer: Renderer,
    pub kv: Arc<K>,
    pub policy: AlarmDispatchPolicy,
    pub wakeup: Arc<Notify>,
    pub tracker: Arc<ExecutorTracker>,
    pub counters: Arc<Counters>,
}

pub struct Runner<L, K> {
    worker: Worker,
    state: Worker,
    sender: Sender<L>,
    renderer: Renderer,
    kv: Arc<K>,
    policy: AlarmDispatchPolicy,
    wakeup: Arc<Notify>,
    tracker: Arc<ExecutorTracker>,
    counters: Arc<Counters>,
    recovery: Recovery,
    metrics: Metrics,
}

impl<L: RoomLister, K: Kv> Runner<L, K> {
    pub fn new(parts: Parts<L, K>) -> Self {
        let state = parts
            .worker
            .store()
            .clone()
            .with_deadline(STATE_TIMEOUT)
            .worker(parts.worker.id());
        Self {
            recovery: Recovery::new(&parts.policy),
            worker: parts.worker,
            state,
            sender: parts.sender,
            renderer: parts.renderer,
            kv: parts.kv,
            policy: parts.policy,
            wakeup: parts.wakeup,
            tracker: parts.tracker,
            counters: parts.counters,
            metrics: Metrics::default(),
        }
    }

    pub async fn run(&self, shutdown: &CancellationToken) {
        let mut idle = Idle::new(&self.policy);
        let mut since_wake = 0;
        while !shutdown.is_cancelled() {
            if self.turn(&mut idle, &mut since_wake, shutdown).await == Woken::Cancelled {
                return;
            }
        }
    }

    async fn turn(
        &self,
        idle: &mut Idle,
        since_wake: &mut usize,
        shutdown: &CancellationToken,
    ) -> Woken {
        match self.run_once(shutdown).await {
            Err(error) if !shutdown.is_cancelled() => {
                tracing::warn!(%error, "Alarm dispatch loop iteration failed");
                pause(ERROR_PAUSE, shutdown).await
            }
            Err(_) => Woken::Cancelled,
            Ok(false) => {
                *since_wake = 0;
                self.metrics.empty_polls.add(1);
                idle.wait(&self.wakeup, shutdown, &self.metrics).await
            }
            Ok(true) => {
                idle.reset();
                *since_wake += 1;
                self.after_batch(since_wake, shutdown).await
            }
        }
    }

    async fn after_batch(&self, since_wake: &mut usize, shutdown: &CancellationToken) -> Woken {
        let limit = self.policy.max_batches_per_wake;
        if limit == 0 || *since_wake < limit {
            return Woken::Consumed;
        }
        *since_wake = 0;
        pause(YIELD_PAUSE, shutdown).await
    }

    pub async fn run_once(&self, shutdown: &CancellationToken) -> Result<bool, Error> {
        self.recovery.maybe_run(self.worker.store()).await;
        let max = u32::try_from(self.policy.max_batch).unwrap_or(u32::MAX);
        let drained = self
            .worker
            .drain(max, self.policy.lease)
            .await
            .map_err(Error::Drain)?;
        let Drained {
            leased,
            rejected,
            release,
        } = drained;
        self.metrics.claimed.add(leased.len() + rejected.len());
        self.metrics.dlq.add(rejected.len());
        if let Err(unreleased) = self.release(release).await {
            tracing::warn!(error = %unreleased, "release rejected alarm dispatch claim keys failed");
        }
        if leased.is_empty() {
            return Ok(false);
        }
        self.dispatch_groups(group::group(leased), shutdown)
            .await
            .map(|()| true)
    }

    pub fn export(&self, families: &mut Families) {
        self.metrics.export(families);
        self.recovery.export(families);
        self.renderer.export(families);
    }

    async fn dispatch_groups(
        &self,
        groups: Vec<Group>,
        shutdown: &CancellationToken,
    ) -> Result<(), Error> {
        let mut members = self.renderer.members();
        let mut pending = groups.into_iter();
        while let Some(group) = pending.next() {
            if shutdown.is_cancelled() {
                let unbegun: Vec<Group> = std::iter::once(group).chain(pending).collect();
                return self.release_unbegun(&unbegun).await;
            }
            if let Err(error) = self.dispatch(&group, &mut members, shutdown).await {
                return Err(self.abort_remaining(pending, error).await);
            }
        }
        Ok(())
    }

    async fn abort_remaining(&self, pending: impl Iterator<Item = Group>, cause: Error) -> Error {
        let unbegun: Vec<Group> = pending.collect();
        if unbegun.is_empty() {
            return cause;
        }
        if let Err(release_error) = self.release_unbegun(&unbegun).await {
            tracing::warn!(
                error = %release_error,
                "release remaining alarm dispatch groups after dispatch error failed"
            );
        }
        cause
    }

    async fn release_unbegun(&self, groups: &[Group]) -> Result<(), Error> {
        let claims: Vec<Claim> = groups.iter().flat_map(Group::claims).collect();
        self.observed(self.state.release_leased(&claims).await)
            .map_err(state("release unsent alarm dispatch at shutdown"))
    }

    async fn dispatch(
        &self,
        group: &Group,
        members: &mut Members,
        shutdown: &CancellationToken,
    ) -> Result<(), Error> {
        if let Some(invalid) = group.invalid {
            return self.pre_send_failure(group, &Cause::Invalid(invalid)).await;
        }
        let request = match self.prepare(group, members).await {
            Ok(request) => request,
            Err(Prepare::Miss(miss)) => return self.pre_send_miss(group, &miss).await,
            Err(Prepare::Failed(cause)) => return self.pre_send_failure(group, &cause).await,
        };
        if request.room_id != group.room_id {
            tracing::error!(
                room = %privacylog::pseudonym(&group.room_id),
                envelopes = group.members.len(),
                "alarm dispatch stored send unit room differs from the claimed group; not sending"
            );
            return self.pre_send_failure(group, &Cause::RoomMismatch).await;
        }
        self.send_prepared(group, &request, shutdown).await
    }

    async fn prepare(&self, group: &Group, members: &mut Members) -> Result<SendRequest, Prepare> {
        let claims = group.claims();
        if !group.unpinned() {
            let loaded = self.observed(self.worker.load_request(&group.unit, &claims).await);
            match loaded {
                Ok(Some(request)) => return Ok(request),
                Ok(None) => {}
                Err(error) => return Err(Prepare::ledger("load immutable request", error)),
            }
        }
        let draft = self.draft(group, members).await?;
        self.observed(self.worker.pin_request(&group.unit, &claims, &draft).await)
            .map_err(|error| Prepare::ledger("pin immutable request", error))
    }

    async fn draft(&self, group: &Group, members: &mut Members) -> Result<Draft, Prepare> {
        let variants = self
            .renderer
            .render(&group.events(), members, kakaobot::is_room(&group.room_id))
            .await
            .map_err(|error| Prepare::Failed(Cause::Render(error)))?;
        if let Some(body) = variants.card {
            return Ok(Draft {
                body,
                route: Route::KakaoCard,
            });
        }
        let prepared = self
            .sender
            .prepare(&group.room_id, &variants.plain, &variants.rich_text)
            .await;
        Ok(Draft {
            body: prepared.body,
            route: stored_route(prepared.route),
        })
    }

    async fn send_prepared(
        &self,
        group: &Group,
        request: &SendRequest,
        shutdown: &CancellationToken,
    ) -> Result<(), Error> {
        if shutdown.is_cancelled() {
            return self.release_unbegun(std::slice::from_ref(group)).await;
        }
        if !self.begin(group).await? {
            return Ok(());
        }
        if shutdown.is_cancelled() {
            return self.requeue_pre_send(group, &Cause::Canceled).await;
        }
        match self.transmit(request, shutdown).await {
            Ok(iris_request_id) => self.mark_sent(group, iris_request_id).await,
            Err(cause) => self.post_send_failure(group, request, &cause).await,
        }
    }

    async fn begin(&self, group: &Group) -> Result<bool, Error> {
        let begun = self.observed(
            self.state
                .begin_request(&group.unit, &group.claims(), self.policy.lease)
                .await,
        );
        let Err(error) = begun else {
            return Ok(true);
        };
        self.metrics.mark_sending_failed.add(1);
        if let Some(miss) = error.miss() {
            self.pre_send_miss(group, miss).await?;
        } else {
            let cause = Cause::Ledger("begin immutable alarm send", error);
            self.requeue_pre_send(group, &cause).await?;
        }
        Ok(false)
    }

    async fn transmit(
        &self,
        request: &SendRequest,
        shutdown: &CancellationToken,
    ) -> Result<String, Cause> {
        let attempt = self.tracker.begin_attempt(std::time::Instant::now());
        let delivery = Box::pin(deliver(&self.sender, request));
        let sent = tokio::select! {
            biased;
            () = shutdown.cancelled() => Err(Cause::Canceled),
            result = bounded(self.policy.attempt_timeout, delivery) => result,
        };
        drop(attempt);
        let outcome = sent
            .as_ref()
            .map_or_else(Cause::attempt, |_| AttemptOutcome::Success);
        self.counters.record_attempt(outcome);
        if outcome != AttemptOutcome::Success {
            tracing::warn!(
                outcome = outcome.as_str(),
                "alarm dispatch send attempt finished"
            );
        }
        sent
    }

    async fn mark_sent(&self, group: &Group, iris_request_id: String) -> Result<(), Error> {
        let admitted = Admitted {
            iris_request_id,
            first_check: FIRST_CHECK_DELAY.min(self.policy.handoff_horizon),
        };
        let marked = self.observed(
            self.state
                .mark_sent(group.unit.id, &group.claims(), &admitted)
                .await,
        );
        if marked.is_err() {
            self.metrics.mark_sent_failed.add(1);
        }
        marked.map_err(state("mark alarm dispatch sent"))
    }

    async fn pre_send_miss(&self, group: &Group, miss: &Miss) -> Result<(), Error> {
        let held = miss.rows.iter().all(|row| row.reason.ownership_held());
        if held && miss.has(Reason::MemberTerminal) {
            let error = StoredError::new(CODE_UNKNOWN, &miss.to_string());
            return self.quarantine(group, &error).await.map_err(state(
                "quarantine alarm dispatch with terminal send unit member",
            ));
        }
        if held && miss.has(Reason::MembershipChanged) {
            return self
                .observed(self.state.release_leased(&group.claims()).await)
                .map_err(state(
                    "release alarm dispatch with changed send unit membership",
                ));
        }
        tracing::warn!(
            room = %privacylog::pseudonym(&group.room_id),
            envelopes = group.members.len(),
            error = %miss,
            "alarm dispatch claim lost before send; leaving rows to their owner"
        );
        Ok(())
    }

    async fn requeue_pre_send(&self, group: &Group, cause: &Cause) -> Result<(), Error> {
        let error = cause.stored();
        let requeues: Vec<Requeue> = group
            .members
            .iter()
            .map(|member| Requeue {
                claim: member.delivery.claim,
                after: PRE_SEND_RETRY,
                error: error.clone(),
            })
            .collect();
        let outcome = self.observed(self.state.requeue_pre_send(&requeues).await);
        let unapplied = outcome
            .as_ref()
            .err()
            .map(|error| error.miss().map(Miss::unapplied_ids));
        match unapplied {
            None => self.metrics.retry_scheduled.add(requeues.len()),
            Some(Some(ids)) => self
                .metrics
                .retry_scheduled
                .add(requeues.len().saturating_sub(ids.len())),
            Some(None) => {}
        }
        outcome.map_err(state("requeue alarm dispatch before send"))
    }

    async fn quarantine(&self, group: &Group, error: &StoredError) -> Result<(), ledger::Error> {
        let terminals: Vec<Terminal> = group
            .members
            .iter()
            .map(|member| Terminal {
                claim: member.delivery.claim,
                error: error.clone(),
            })
            .collect();
        self.observed(self.state.quarantine(&terminals).await)?;
        self.metrics.quarantined.add(terminals.len());
        Ok(())
    }

    async fn pre_send_failure(&self, group: &Group, cause: &Cause) -> Result<(), Error> {
        let plan = self.plan(group, cause);
        self.finalize(&plan, Routing::PreSend).await
    }

    async fn post_send_failure(
        &self,
        group: &Group,
        request: &SendRequest,
        cause: &Cause,
    ) -> Result<(), Error> {
        let official = kakaobot::is_room(&request.room_id);
        let uncertain = cause.outcome() != Outcome::Failed;
        if cause.retryable_post_send() && !(official && uncertain) {
            return self.retry_sending_failure(group, cause, uncertain).await;
        }
        if let Cause::Send(iris::SendError::Iris(error)) = cause
            && error.reply_conflict() == Some(iris_client::ReplyConflict::RoomNotJoined)
        {
            let receipt = error
                .http_error()
                .and_then(iris_client::HttpError::failed_request_id);
            self.observed(
                self.state
                    .cancel_absent_room(group.unit.id, &group.claims(), receipt)
                    .await,
            )
            .map_err(state("cancel alarm dispatch for absent room"))?;
            self.metrics.room_not_joined.add(group.members.len());
            tracing::warn!(
                room = %privacylog::pseudonym(&group.room_id),
                envelopes = group.members.len(),
                reason = "handoff_room_not_joined",
                "alarm dispatch send rejected because the bot account is not in the room; delivery closed and room paused"
            );
            return Ok(());
        }
        if cause.reissuable() {
            return self.reissue(group, request, cause).await;
        }
        self.post_send_quarantine(group, &cause.stored()).await
    }

    async fn retry_sending_failure(
        &self,
        group: &Group,
        cause: &Cause,
        quarantine_terminal: bool,
    ) -> Result<(), Error> {
        let plan = self.plan(group, cause);
        if quarantine_terminal && plan.terminal() {
            return self.post_send_quarantine(group, &cause.stored()).await;
        }
        self.finalize(&plan, Routing::Sending).await
    }

    async fn post_send_quarantine(&self, group: &Group, error: &StoredError) -> Result<(), Error> {
        self.quarantine(group, error)
            .await
            .map_err(state("quarantine alarm dispatch after send failure"))?;
        self.metrics.post_send_quarantined.add(group.members.len());
        Ok(())
    }

    async fn reissue(
        &self,
        group: &Group,
        request: &SendRequest,
        cause: &Cause,
    ) -> Result<(), Error> {
        let plan = self.plan(group, cause);
        if !plan.terminal() {
            let reissued = self.observed(
                self.state
                    .reissue_request(group.unit.id, request, &plan.reissues())
                    .await,
            );
            match reissued {
                Ok(()) => return Ok(()),
                Err(ledger::Error::GenerationExhausted) => {}
                Err(error) => return Err(state("persist reissued alarm request")(error)),
            }
        }
        let error = StoredError::new(
            cause.code(),
            &format!("alarm request reissue budget exhausted: {cause}"),
        );
        self.post_send_quarantine(group, &error).await
    }

    fn plan(&self, group: &Group, cause: &Cause) -> Plan {
        let plan = Plan::new(&group.members, cause);
        self.metrics.retry_after_clamped.add_count(plan.clamped);
        plan
    }

    async fn route(
        &self,
        failures: &[Failure],
        routing: Routing,
    ) -> Result<Vec<String>, ledger::Error> {
        let routed = match routing {
            Routing::PreSend => self.state.route_failures(failures).await,
            Routing::Sending => self.state.route_sending_failures(failures).await,
        };
        self.counted(failures, routed)
    }

    async fn finalize(&self, plan: &Plan, routing: Routing) -> Result<(), Error> {
        let routed = self.route(&plan.routed(), routing).await;
        let error = match routed {
            Ok(keys) => return self.release(keys).await.map_err(Error::Release),
            Err(error) => error,
        };
        let Some(miss) = error.miss() else {
            return Err(self.fallback(plan, routing, error).await);
        };
        let unreleased = self.release(miss.release.clone()).await.err();
        Err(Error::Route {
            source: error,
            unreleased,
        })
    }

    async fn fallback(&self, plan: &Plan, routing: Routing, source: ledger::Error) -> Error {
        match self.route(&plan.requeued(), routing).await {
            Ok(_) => Error::Route {
                source,
                unreleased: None,
            },
            Err(fallback) => Error::Fallback {
                source,
                fallback: Box::new(fallback),
            },
        }
    }

    fn counted(
        &self,
        failures: &[Failure],
        routed: Result<Vec<String>, ledger::Error>,
    ) -> Result<Vec<String>, ledger::Error> {
        let routed = self.observed(routed);
        let unapplied = match &routed {
            Ok(_) => Some(Vec::new()),
            Err(error) => error.miss().map(Miss::unapplied_ids),
        };
        if let Some(unapplied) = unapplied {
            let applied = Plan::applied(failures, &unapplied);
            self.metrics.retry_scheduled.add_count(applied.retry);
            self.metrics.dlq.add_count(applied.dlq);
        }
        routed
    }

    async fn release(&self, keys: Vec<String>) -> Result<(), Unreleased> {
        if keys.is_empty() {
            return Ok(());
        }
        let count = keys.len();
        ledger::release(Arc::clone(&self.kv), keys).await?;
        self.metrics.claim_released.add(count);
        Ok(())
    }

    fn observed<T>(&self, result: Result<T, ledger::Error>) -> Result<T, ledger::Error> {
        if let Err(error) = &result
            && let Some(miss) = error.miss()
        {
            self.metrics.partial(miss);
        }
        result
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Routing {
    PreSend,
    Sending,
}

#[derive(Debug)]
enum Prepare {
    Miss(Miss),
    Failed(Cause),
}

impl Prepare {
    fn ledger(step: &'static str, error: ledger::Error) -> Self {
        match error.miss() {
            Some(miss) => Self::Miss(miss.clone()),
            None => Self::Failed(Cause::Ledger(step, error)),
        }
    }
}

const fn stored_route(route: iris::Route) -> Route {
    match route {
        iris::Route::Text => Route::Text,
        iris::Route::RichText => Route::RichText,
    }
}

async fn deliver<L: RoomLister>(
    sender: &Sender<L>,
    request: &SendRequest,
) -> Result<String, iris::SendError> {
    let route = match request.route {
        Route::KakaoCard => {
            return sender
                .send_kakao_card(&request.room_id, &request.body, &request.client_request_id)
                .await;
        }
        Route::Text => iris::Route::Text,
        Route::RichText => iris::Route::RichText,
    };
    let prepared = Prepared {
        route,
        body: request.body.clone(),
    };
    sender
        .send(&request.room_id, &prepared, &request.client_request_id)
        .await
}

async fn bounded(
    limit: Duration,
    send: impl Future<Output = Result<String, iris::SendError>>,
) -> Result<String, Cause> {
    if limit.is_zero() {
        return send.await.map_err(Cause::Send);
    }
    tokio::time::timeout(limit, send)
        .await
        .map_err(|_| Cause::Timeout)?
        .map_err(Cause::Send)
}
