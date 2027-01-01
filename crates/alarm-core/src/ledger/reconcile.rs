use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_store::iris::Decision;
use tokio::task::JoinError;

use super::{connection::Store, error::Error, handoff::HandoffClaim, redact::StoredError};
use crate::handoff::{Claims, Disposition, Due, Ledger, LedgerError, Settlement};
use crate::kv::{Kv, KvError};

const MAX_ATTEMPTS: i32 = 3;
const RETRY_STEP_SECONDS: u64 = 5;
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Reconciled<K> {
    store: Store,
    kv: Arc<K>,
}

impl<K> Reconciled<K> {
    pub const fn new(store: Store, kv: Arc<K>) -> Self {
        Self { store, kv }
    }

    fn store_until(&self, deadline: Instant) -> Store {
        self.store
            .clone()
            .with_deadline(deadline.saturating_duration_since(Instant::now()))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Unreleased {
    #[error(transparent)]
    Kv(KvError),
    #[error("release timed out after {RELEASE_TIMEOUT:?}")]
    TimedOut,
    #[error("release task ended: {0}")]
    Aborted(#[source] JoinError),
}

#[derive(Debug, thiserror::Error)]
pub enum ReconcileError {
    #[error("{0}")]
    Ledger(#[from] Error),
    #[error("handoff dlq committed but claim keys not released: {0}")]
    Unreleased(#[source] Unreleased),
}

impl LedgerError for ReconcileError {
    fn disposition(&self) -> Disposition {
        match self {
            Self::Ledger(Error::CheckClosed(_)) => Disposition::CheckClosed,
            Self::Ledger(_) => Disposition::Recheck,
            Self::Unreleased(_) => Disposition::Failed,
        }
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

pub async fn release<K: Kv>(kv: Arc<K>, keys: Vec<String>) -> Result<(), Unreleased> {
    let detached =
        tokio::spawn(async move { tokio::time::timeout(RELEASE_TIMEOUT, kv.delete(&keys)).await });
    match detached.await {
        Ok(Ok(Ok(_))) => Ok(()),
        Ok(Ok(Err(error))) => Err(Unreleased::Kv(error)),
        Ok(Err(_)) => Err(Unreleased::TimedOut),
        Err(error) => Err(Unreleased::Aborted(error)),
    }
}

impl<K: Kv> Ledger for Reconciled<K> {
    type Claim = HandoffClaim;
    type Error = ReconcileError;

    fn name(&self) -> &'static str {
        "alarm dispatch"
    }

    async fn claim_due(
        &self,
        limit: usize,
        soft_claim: Duration,
        deadline: Instant,
    ) -> Claims<Self> {
        let limit = u32::try_from(limit).unwrap_or(u32::MAX);
        Ok(self
            .store_until(deadline)
            .claim_handoff_due(limit, soft_claim)
            .await?)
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
        let store = self.store_until(settlement.deadline);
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
            Decision::Exhausted => {
                let keys = store.dlq_after_handoff(claim, &error).await?;
                return release(Arc::clone(&self.kv), keys)
                    .await
                    .map_err(ReconcileError::Unreleased);
            }
            Decision::RoomNotJoined => store.room_not_joined_after_handoff(claim, &error).await,
            Decision::Quarantine { .. } => store.quarantine_after_handoff(claim, &error).await,
        };
        Ok(settled?)
    }
}
