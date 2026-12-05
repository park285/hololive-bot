use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_shared::iris::Decision;
use tokio::task::JoinError;

use super::{Error, HandoffClaim, Store, StoredError};
use crate::handoff::{Claims, Due, Ledger, LedgerError, Settlement};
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

#[derive(Debug)]
pub enum Unreleased {
    Kv(KvError),
    TimedOut,
    Aborted(JoinError),
}

impl fmt::Display for Unreleased {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kv(error) => fmt::Display::fmt(error, f),
            Self::TimedOut => write!(f, "release timed out after {RELEASE_TIMEOUT:?}"),
            Self::Aborted(error) => write!(f, "release task ended: {error}"),
        }
    }
}

#[derive(Debug)]
pub enum ReconcileError {
    Ledger(Error),
    Unreleased(Unreleased),
}

impl fmt::Display for ReconcileError {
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

impl std::error::Error for ReconcileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Ledger(error) => Some(error),
            Self::Unreleased(Unreleased::Kv(error)) => Some(error),
            Self::Unreleased(Unreleased::Aborted(error)) => Some(error),
            Self::Unreleased(Unreleased::TimedOut) => None,
        }
    }
}

impl LedgerError for ReconcileError {
    fn rechecked(&self) -> bool {
        matches!(self, Self::Ledger(_))
    }
}

impl From<Error> for ReconcileError {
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
