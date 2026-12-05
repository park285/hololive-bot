use std::fmt;
use std::future::Future;
use std::time::{Duration, Instant};

use hololive_shared::iris::Decision;

use super::{Error, HandoffClaim, Store, StoredError};
use crate::handoff::{Claims, Due, Ledger, LedgerError, Settlement};

const MAX_ATTEMPTS: i32 = 3;
const RETRY_STEP_SECONDS: u64 = 5;

pub trait Release: Send + Sync + 'static {
    type Error: std::error::Error + Send + 'static;

    fn release(&self, keys: Vec<String>) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

pub struct Reconciled<R> {
    store: Store,
    release: R,
}

impl<R> Reconciled<R> {
    pub const fn new(store: Store, release: R) -> Self {
        Self { store, release }
    }
}

#[derive(Debug)]
pub enum ReconcileError<E> {
    Ledger(Error),
    Unreleased(E),
}

impl<E: fmt::Display> fmt::Display for ReconcileError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ledger(error) => fmt::Display::fmt(error, f),
            Self::Unreleased(error) => write!(
                f,
                "handoff dlq committed but claim keys not released: {error}"
            ),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for ReconcileError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Ledger(error) => Some(error),
            Self::Unreleased(error) => Some(error),
        }
    }
}

impl<E: std::error::Error + Send + 'static> LedgerError for ReconcileError<E> {
    fn rechecked(&self) -> bool {
        matches!(self, Self::Ledger(_))
    }
}

impl<E> From<Error> for ReconcileError<E> {
    fn from(error: Error) -> Self {
        Self::Ledger(error)
    }
}

fn retry_after(claim: &HandoffClaim) -> Duration {
    let attempt = u64::from((claim.attempt_count + 1).unsigned_abs());
    Duration::from_secs(RETRY_STEP_SECONDS * attempt)
}

fn stored(decision: &Decision) -> StoredError {
    StoredError::new(
        decision.code().map_or("", |code| code.as_str()),
        decision.detail(),
    )
}

impl<R: Release> Ledger for Reconciled<R> {
    type Claim = HandoffClaim;
    type Error = ReconcileError<R::Error>;

    fn name(&self) -> &'static str {
        "alarm dispatch"
    }

    async fn claim_due(
        &self,
        limit: usize,
        soft_claim: Duration,
        _deadline: Instant,
    ) -> Claims<Self> {
        let limit = u32::try_from(limit).unwrap_or(u32::MAX);
        Ok(self.store.claim_handoff_due(limit, soft_claim).await?)
    }

    fn due(&self, claim: &HandoffClaim) -> Due {
        Due {
            request_id: claim.iris_request_id.clone(),
            subject: format!("send_unit_id={}", claim.unit_id),
            elapsed: claim.elapsed.unwrap_or_default(),
            generation: claim.generation.unsigned_abs(),
            retry_budget_left: claim.attempt_count + 1 < MAX_ATTEMPTS,
        }
    }

    async fn settle(
        &self,
        claim: &HandoffClaim,
        settlement: Settlement<'_>,
    ) -> Result<(), Self::Error> {
        let decision = settlement.decision;
        let error = stored(decision);
        let store = &self.store;
        let settled = match decision {
            Decision::Complete => store.complete_handoff(claim).await,
            Decision::Reschedule => {
                store
                    .reschedule_handoff(claim, settlement.step, settlement.horizon)
                    .await
            }
            Decision::Reissue => {
                store
                    .reissue_after_handoff(claim, retry_after(claim), &error)
                    .await
            }
            Decision::Exhausted => return self.dead_letter(claim, &error).await,
            Decision::RoomNotJoined => store.room_not_joined_after_handoff(claim, &error).await,
            Decision::Quarantine { .. } => store.quarantine_after_handoff(claim, &error).await,
        };
        Ok(settled?)
    }
}

impl<R: Release> Reconciled<R> {
    async fn dead_letter(
        &self,
        claim: &HandoffClaim,
        error: &StoredError,
    ) -> Result<(), ReconcileError<R::Error>> {
        let keys = self.store.dlq_after_handoff(claim, error).await?;
        self.release
            .release(keys)
            .await
            .map_err(ReconcileError::Unreleased)
    }
}
