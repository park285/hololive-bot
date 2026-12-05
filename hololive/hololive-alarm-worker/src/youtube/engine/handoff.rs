use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_shared::iris::Decision;

use super::metrics::Metrics;
use crate::handoff::{Claims, Due, Ledger, LedgerError, Settlement};
use crate::youtube::store::{
    ApplyError, ApplyOutcome, ApplyResult, HandoffClaim, HandoffFailure, HandoffReason, Store,
    StoreError,
};

const FENCE_MISS: &str =
    "youtube delivery handoff check lost its claim or logical group changed; not applied";
const CHECK_CLOSED: &str =
    "youtube delivery handoff check closed; frozen members changed since admission";

pub struct Handoffs {
    store: Store,
    metrics: Arc<Metrics>,
    max_retries: u32,
}

impl Handoffs {
    pub const fn new(store: Store, metrics: Arc<Metrics>, max_retries: u32) -> Self {
        Self {
            store,
            metrics,
            max_retries,
        }
    }
}

#[derive(Debug)]
pub enum HandoffError {
    Store(StoreError),
    Apply(ApplyError),
    NotApplied(ApplyOutcome),
    TimedOut,
}

impl fmt::Display for HandoffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(StoreError::Fence(_))
            | Self::Apply(ApplyError {
                error: StoreError::Fence(_),
                ..
            }) => f.write_str(FENCE_MISS),
            Self::Store(StoreError::HandoffClosed(_))
            | Self::Apply(ApplyError {
                error: StoreError::HandoffClosed(_),
                ..
            }) => f.write_str(CHECK_CLOSED),
            Self::Store(error) => error.fmt(f),
            Self::Apply(error) => error.fmt(f),
            Self::NotApplied(outcome) => write!(f, "outcome {}", outcome.label()),
            Self::TimedOut => f.write_str("youtube delivery handoff settlement deadline exceeded"),
        }
    }
}

impl std::error::Error for HandoffError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(error) => Some(error),
            Self::Apply(error) => Some(error),
            Self::NotApplied(_) | Self::TimedOut => None,
        }
    }
}

impl LedgerError for HandoffError {
    fn rechecked(&self) -> bool {
        match self {
            Self::Store(error) | Self::Apply(ApplyError { error, .. }) => matches!(
                error,
                StoreError::Fence(_) | StoreError::HandoffClosed(_) | StoreError::Commit(_)
            ),
            Self::NotApplied(_) | Self::TimedOut => true,
        }
    }
}

const fn operation(decision: &Decision) -> &'static str {
    match decision {
        Decision::Complete => "handoff_complete",
        Decision::Reschedule => "handoff_reschedule",
        Decision::Reissue => "handoff_reissue",
        Decision::Exhausted => "handoff_exhausted",
        Decision::RoomNotJoined => "handoff_room_not_joined",
        Decision::Quarantine { .. } => "handoff_quarantine",
    }
}

const fn failure(decision: &Decision) -> Option<HandoffFailure> {
    match decision {
        Decision::Complete | Decision::Reschedule => None,
        Decision::Reissue => Some(HandoffFailure::Reissue),
        Decision::Exhausted => Some(HandoffFailure::Exhaust),
        Decision::RoomNotJoined => Some(HandoffFailure::PauseRoom),
        Decision::Quarantine { .. } => Some(HandoffFailure::Quarantine),
    }
}

const fn ledger_operations(decision: &Decision) -> &'static [&'static str] {
    match decision {
        Decision::Reissue | Decision::Exhausted | Decision::RoomNotJoined => {
            &["handoff_delete_sent"]
        }
        Decision::Quarantine { .. } => &["handoff_delete_sent", "record_quarantined"],
        Decision::Complete | Decision::Reschedule => &[],
    }
}

impl Handoffs {
    async fn apply(
        &self,
        claim: &HandoffClaim,
        settlement: &Settlement<'_>,
    ) -> Result<ApplyResult, ApplyError> {
        let decision = settlement.decision;
        let Some(failure) = failure(decision) else {
            return if *decision == Decision::Complete {
                self.store.complete_handoff(claim).await
            } else {
                self.store
                    .reschedule_handoff(claim, settlement.step, settlement.horizon)
                    .await
            };
        };
        let reason = HandoffReason {
            code: decision.code().map_or("", |code| code.as_str()),
            detail: decision.detail(),
        };
        self.store.settle_handoff(claim, failure, reason).await
    }

    fn observe(
        &self,
        decision: &Decision,
        result: &ApplyResult,
        units: usize,
    ) -> Result<(), HandoffError> {
        self.metrics
            .lifecycle(operation(decision), Ok(result), units);
        if result.outcome != ApplyOutcome::Applied {
            return Err(HandoffError::NotApplied(result.outcome));
        }
        for ledger in ledger_operations(decision) {
            self.metrics.ledger(ledger, result.outcome, units);
        }
        Ok(())
    }
}

impl Ledger for Handoffs {
    type Claim = HandoffClaim;
    type Error = HandoffError;

    fn name(&self) -> &'static str {
        "youtube delivery"
    }

    async fn claim_due(
        &self,
        limit: usize,
        soft_claim: Duration,
        deadline: Instant,
    ) -> Claims<Self> {
        tokio::time::timeout_at(
            deadline.into(),
            self.store.claim_handoff_due(limit, soft_claim),
        )
        .await
        .map_err(|_| HandoffError::TimedOut)?
        .map_err(HandoffError::Store)
    }

    fn due(&self, claim: &HandoffClaim) -> Due {
        let subject = claim.member_ids.first().map_or_else(
            || format!("delivery_ids.count={}", claim.member_ids.len()),
            |first| {
                format!(
                    "delivery_ids.count={} delivery_ids.first_id={first}",
                    claim.member_ids.len()
                )
            },
        );
        Due {
            request_id: claim.iris_request_id.clone(),
            subject,
            elapsed: claim.elapsed.unwrap_or_default(),
            generation: claim.generation.unsigned_abs(),
            retry_budget_left: i64::from(claim.attempt_count) + 1 < i64::from(self.max_retries),
        }
    }

    async fn settle(
        &self,
        claim: &HandoffClaim,
        settlement: Settlement<'_>,
    ) -> Result<(), HandoffError> {
        let applied =
            tokio::time::timeout_at(settlement.deadline.into(), self.apply(claim, &settlement))
                .await
                .map_err(|_| HandoffError::TimedOut)?;
        let units = claim.member_ids.len();
        match applied {
            Ok(result) => self.observe(settlement.decision, &result, units),
            Err(error) => {
                self.metrics
                    .lifecycle(operation(settlement.decision), Err(&error), units);
                Err(HandoffError::Apply(error))
            }
        }
    }
}
