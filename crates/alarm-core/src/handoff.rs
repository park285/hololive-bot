use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use hololive_shared::kakaobot::Receipt;
use hololive_shared::metrics::{Families, Metric};
use hololive_store::iris::{Check, Decision, Lookup, decide, next_step};
use iris_client::{Client, Error as IrisError, ReplyStatusSnapshot};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;

pub const BATCH: usize = 32;
const SOFT_CLAIM: Duration = Duration::from_secs(15);
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const STATE_TIMEOUT: Duration = Duration::from_secs(5);
const SETTLE_CONCURRENCY: usize = 2;
const ROOM_NOT_JOINED: Metric<'static> = Metric::counter(
    "alarm_handoff_room_not_joined_total",
    "Total handoff checks settled because Iris reported that the bot account is not in the target room, by ledger.",
);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Due {
    pub request_id: String,
    pub subject: String,
    pub elapsed: Duration,
    pub generation: u32,
    pub retry_budget_left: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Settlement<'a> {
    pub decision: &'a Decision,
    pub step: Duration,
    pub horizon: Duration,
    pub deadline: Instant,
}

pub type Claims<L> = Result<Vec<<L as Ledger>::Claim>, <L as Ledger>::Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    Recheck,
    CheckClosed,
    Failed,
}

pub trait LedgerError: std::error::Error + Send + 'static {
    fn disposition(&self) -> Disposition;
}

pub trait Ledger: Send + Sync + 'static {
    type Claim: Send + Sync + 'static;
    type Error: LedgerError;

    fn name(&self) -> &'static str;

    fn claim_due(
        &self,
        limit: usize,
        soft_claim: Duration,
        deadline: Instant,
    ) -> impl Future<Output = Claims<Self>> + Send;

    fn due(&self, claim: &Self::Claim) -> Due;

    fn settle(
        &self,
        claim: &Self::Claim,
        settlement: Settlement<'_>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

pub trait ReplyStatus: Send + Sync + 'static {
    fn reply_status(
        &self,
        request_id: &str,
    ) -> impl Future<Output = Result<ReplyStatusSnapshot, IrisError>> + Send;
}

impl ReplyStatus for Client {
    async fn reply_status(&self, request_id: &str) -> Result<ReplyStatusSnapshot, IrisError> {
        self.get_reply_status(request_id).await
    }
}

struct Shared<L, S> {
    ledger: Arc<L>,
    status: Arc<S>,
    horizon: Duration,
    settle_slots: Semaphore,
    room_not_joined: AtomicU64,
}

pub struct Reconciler<L, S> {
    shared: Arc<Shared<L, S>>,
    poll_interval: Duration,
}

impl<L: Ledger, S: ReplyStatus> Reconciler<L, S> {
    pub fn new(ledger: Arc<L>, status: Arc<S>, horizon: Duration, poll_interval: Duration) -> Self {
        Self {
            shared: Arc::new(Shared {
                ledger,
                status,
                horizon,
                settle_slots: Semaphore::new(SETTLE_CONCURRENCY),
                room_not_joined: AtomicU64::new(0),
            }),
            poll_interval,
        }
    }

    pub async fn run(&self, shutdown: &CancellationToken) {
        loop {
            let full = self.claim_round(shutdown).await;
            if shutdown.is_cancelled() {
                return;
            }
            if full {
                continue;
            }
            tokio::select! {
                () = shutdown.cancelled() => return,
                () = tokio::time::sleep(self.poll_interval) => {}
            }
        }
    }

    async fn claim_round(&self, shutdown: &CancellationToken) -> bool {
        match self.run_once(shutdown).await {
            Ok(claimed) => claimed == BATCH,
            Err(error) => {
                tracing::warn!(ledger = self.shared.ledger.name(), %error, "handoff claim failed");
                false
            }
        }
    }

    pub async fn run_once(&self, shutdown: &CancellationToken) -> Result<usize, L::Error> {
        let claims = self
            .shared
            .ledger
            .claim_due(BATCH, SOFT_CLAIM, Instant::now() + STATE_TIMEOUT)
            .await?;
        let claimed = claims.len();
        let mut checks = JoinSet::new();
        for claim in claims {
            let shared = Arc::clone(&self.shared);
            let shutdown = shutdown.clone();
            checks.spawn(async move { shared.reconcile(claim, &shutdown).await });
        }
        while let Some(joined) = checks.join_next().await {
            if let Err(error) = joined {
                tracing::error!(ledger = self.shared.ledger.name(), %error, "handoff check task failed");
            }
        }
        Ok(claimed)
    }

    pub fn export(&self, families: &mut Families) {
        families.add_count(
            ROOM_NOT_JOINED,
            &[("ledger", self.shared.ledger.name())],
            self.shared.room_not_joined.load(Ordering::Relaxed),
        );
    }
}

impl<L: Ledger, S: ReplyStatus> Shared<L, S> {
    async fn reconcile(&self, claim: L::Claim, shutdown: &CancellationToken) {
        let due = self.ledger.due(&claim);
        let Some(decision) = self.decide(&due, shutdown).await else {
            return;
        };
        match self.settle(&claim, &due, &decision).await {
            Ok(()) => self.observe(&due, &decision),
            Err(failure) => self.observe_failure(&due, &decision, &failure),
        }
    }

    async fn decide(&self, due: &Due, shutdown: &CancellationToken) -> Option<Decision> {
        match Receipt::parse(&due.request_id) {
            Some(Receipt::Delivered) => return Some(Decision::Complete),
            Some(Receipt::BotNotInRoom) => return Some(Decision::RoomNotJoined),
            None => {}
        }
        let looked = self.look(&due.request_id, shutdown).await?;
        let status = looked.lookup();
        let decision = decide(&Check {
            request_id: &due.request_id,
            status,
            elapsed: due.elapsed,
            horizon: self.horizon,
            generation: due.generation,
            retry_budget_left: due.retry_budget_left,
        });
        if let (Decision::Reschedule, Some(failure)) = (&decision, status.failure()) {
            tracing::warn!(ledger = self.ledger.name(), subject = %due.subject, error = failure, "handoff status query deferred");
        }
        Some(decision)
    }

    async fn look(&self, request_id: &str, shutdown: &CancellationToken) -> Option<Looked> {
        let looked = tokio::select! {
            () = shutdown.cancelled() => return None,
            looked = tokio::time::timeout(STATUS_TIMEOUT, self.status.reply_status(request_id)) => looked,
        };
        Some(match looked {
            Ok(Ok(snapshot)) => Looked::Found(snapshot),
            Ok(Err(error)) => Looked::Failed(error),
            Err(_) => Looked::TimedOut,
        })
    }

    async fn settle(
        &self,
        claim: &L::Claim,
        due: &Due,
        decision: &Decision,
    ) -> Result<(), Settle<L::Error>> {
        let deadline = Instant::now() + STATE_TIMEOUT;
        let Ok(Ok(_slot)) =
            tokio::time::timeout_at(deadline.into(), self.settle_slots.acquire()).await
        else {
            return Err(Settle::SlotTimeout);
        };
        let settlement = Settlement {
            decision,
            step: next_step(due.elapsed),
            horizon: self.horizon,
            deadline,
        };
        self.ledger
            .settle(claim, settlement)
            .await
            .map_err(Settle::Ledger)
    }

    fn observe_failure(&self, due: &Due, decision: &Decision, failure: &Settle<L::Error>) {
        let ledger = self.ledger.name();
        let subject = due.subject.as_str();
        let action = decision.action();
        let generation = due.generation;
        match failure.disposition() {
            Disposition::Recheck => {
                tracing::warn!(ledger, subject, generation, action, error = %failure, "handoff settlement unconfirmed; the next check decides again");
            }
            Disposition::CheckClosed => {
                let code = decision.code().map_or("", |code| code.as_str());
                tracing::error!(ledger, subject, generation, action, code, error = %failure, "handoff check closed without transition");
            }
            Disposition::Failed => {
                tracing::error!(ledger, subject, generation, action, error = %failure, "handoff check failed");
            }
        }
    }

    fn observe(&self, due: &Due, decision: &Decision) {
        let ledger = self.ledger.name();
        let subject = due.subject.as_str();
        let reason = decision.code().map_or("", |code| code.as_str());
        let generation = due.generation;
        match decision {
            Decision::Reissue => tracing::warn!(
                ledger,
                subject,
                generation,
                reason,
                "handoff failed; requeued with the next request generation"
            ),
            Decision::Exhausted => tracing::error!(
                ledger,
                subject,
                generation,
                reason,
                "handoff failed; reissue budget exhausted"
            ),
            Decision::Quarantine { detail, .. } => tracing::error!(
                ledger,
                subject,
                generation,
                reason,
                detail,
                "handoff outcome unknown; quarantined"
            ),
            Decision::RoomNotJoined => {
                self.room_not_joined.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(
                    ledger,
                    subject,
                    generation,
                    reason,
                    "handoff rejected because the bot account is not in the room; delivery closed and room paused"
                );
            }
            Decision::Complete | Decision::Reschedule => {}
        }
    }
}

enum Looked {
    Found(ReplyStatusSnapshot),
    Failed(IrisError),
    TimedOut,
}

impl Looked {
    const fn lookup(&self) -> Lookup<'_> {
        match self {
            Self::Found(snapshot) => Lookup::Found(snapshot),
            Self::Failed(error) => Lookup::Failed(error),
            Self::TimedOut => Lookup::TimedOut,
        }
    }
}

#[derive(Debug)]
enum Settle<E> {
    SlotTimeout,
    Ledger(E),
}

impl<E: LedgerError> Settle<E> {
    fn disposition(&self) -> Disposition {
        match self {
            Self::SlotTimeout => Disposition::Recheck,
            Self::Ledger(error) => error.disposition(),
        }
    }
}

impl<E: LedgerError> std::fmt::Display for Settle<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SlotTimeout => {
                f.write_str("wait for a handoff settlement slot: deadline exceeded")
            }
            Self::Ledger(error) => write!(f, "{error}"),
        }
    }
}
