use std::num::NonZeroU32;
use std::time::Duration;

use sqlitedb::rusqlite::types::Value;
use sqlitedb::rusqlite::{OptionalExtension, params};
use time::OffsetDateTime;

use super::super::error::{Error, Operation, TxError};
use super::super::identity::{self, LAST_ERROR_BYTES};
use super::super::{millis_duration, sql, timestamp, unix_millis};
use super::ReplyOutboxRepository;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffStatus {
    HandoffCompleted,
    Dead,
    ManualReview,
    RetryablePreDispatch,
}

impl HandoffStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HandoffCompleted => "handoff_completed",
            Self::Dead => "dead",
            Self::ManualReview => "manual_review",
            Self::RetryablePreDispatch => "retryable_pre_dispatch",
        }
    }

    const fn statement(self) -> &'static str {
        match self {
            Self::HandoffCompleted | Self::Dead => sql::REPLY_OUTBOX_HANDOFF_TERMINAL,
            Self::ManualReview => sql::REPLY_OUTBOX_HANDOFF_SETTLE,
            Self::RetryablePreDispatch => sql::REPLY_OUTBOX_HANDOFF_REQUEUE,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyHandoffClaim {
    pub id: i64,
    pub iris_request_id: String,
    pub elapsed: Duration,
    pub attempts: u32,
    pub operator_replay_grants: u32,
    pub replay_window_closed: bool,
    check_at_ms: i64,
    row_version: i64,
}

impl ReplyHandoffClaim {
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn for_test(attempts: u32, elapsed: Duration, replay_window_closed: bool) -> Self {
        Self {
            id: 1,
            iris_request_id: "req-1".to_owned(),
            elapsed,
            attempts,
            operator_replay_grants: 0,
            replay_window_closed,
            check_at_ms: 0,
            row_version: 1,
        }
    }

    pub fn check_at(&self) -> OffsetDateTime {
        timestamp(2, self.check_at_ms).unwrap_or(OffsetDateTime::UNIX_EPOCH)
    }

    fn fence(&self) -> [Value; 4] {
        [
            self.id.into(),
            self.check_at_ms.into(),
            self.iris_request_id.clone().into(),
            self.row_version.into(),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyHandoffSettlement<'a> {
    pub claim: &'a ReplyHandoffClaim,
    pub status: HandoffStatus,
    pub last_error: &'a str,
    pub retry_after: Duration,
}

impl ReplyOutboxRepository {
    pub async fn claim_handoff_due(
        &self,
        batch: NonZeroU32,
        soft_claim: Duration,
    ) -> Result<Vec<ReplyHandoffClaim>, Error> {
        self.claim_handoff_before(batch, soft_claim, None).await
    }

    pub async fn claim_handoff_before(
        &self,
        batch: NonZeroU32,
        soft_claim: Duration,
        before: Option<OffsetDateTime>,
    ) -> Result<Vec<ReplyHandoffClaim>, Error> {
        let before_ms = before.map_or(i64::MAX, unix_millis);
        let soft_claim_ms = identity::millis("handoff soft claim", soft_claim)?;
        let horizon_ms = self.policy.replay_horizon_ms;
        let cutoff_ms = self.policy.manual_replay_cutoff_ms;
        self.store
            .write(move |tx, now| {
                tx.prepare_cached(&sql::REPLY_OUTBOX_HANDOFF_CLAIM)?
                    .query_map(
                        params![
                            now,
                            batch.get(),
                            horizon_ms,
                            cutoff_ms,
                            soft_claim_ms,
                            before_ms
                        ],
                        |row| {
                            Ok(ReplyHandoffClaim {
                                id: row.get(0)?,
                                iris_request_id: row.get(1)?,
                                check_at_ms: row.get(2)?,
                                row_version: row.get(3)?,
                                elapsed: millis_duration(row.get(4)?),
                                attempts: row.get(5)?,
                                operator_replay_grants: row.get(6)?,
                                replay_window_closed: row.get(7)?,
                            })
                        },
                    )?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(TxError::from)
            })
            .await
            .map_err(|source| Error::write(Operation::ClaimHandoffs, None, source))
    }

    pub async fn settle_handoff(
        &self,
        settlement: &ReplyHandoffSettlement<'_>,
    ) -> Result<bool, Error> {
        let status = settlement.status;
        let retry_ms = matches!(status, HandoffStatus::RetryablePreDispatch)
            .then(|| identity::retry_millis("retry delay", settlement.retry_after))
            .transpose()?;
        let mut args = settlement.claim.fence().to_vec();
        args.push(status.as_str().to_owned().into());
        args.push(identity::clamp_column_text(settlement.last_error, LAST_ERROR_BYTES).into());
        self.exec_one(status.statement(), move |now| {
            args.push(now.into());
            args.extend(retry_ms.map(Value::from));
            args
        })
        .await
        .map_err(|source| Error::write(Operation::SettleHandoff, None, source))
    }

    pub async fn reschedule_handoff(
        &self,
        claim: &ReplyHandoffClaim,
        step: Duration,
        horizon: Duration,
    ) -> Result<Option<Duration>, Error> {
        let step_ms = identity::millis("handoff check step", step)?;
        let horizon_ms = identity::millis("handoff horizon", horizon)?;
        let fence = claim.fence();
        self.store
            .write(move |tx, now| {
                let [id, check_at, request_id, row_version] = fence;
                tx.query_row(
                    sql::REPLY_OUTBOX_HANDOFF_RESCHEDULE,
                    params![
                        id,
                        check_at,
                        request_id,
                        row_version,
                        now,
                        step_ms,
                        horizon_ms
                    ],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map(|delay| delay.map(millis_duration))
                .map_err(TxError::from)
            })
            .await
            .map_err(|source| Error::write(Operation::RescheduleHandoff, None, source))
    }
}
