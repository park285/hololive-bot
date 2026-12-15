use std::num::NonZeroU32;
use std::time::Duration;

use hololive_shared::kakaobot::ROOM_PREFIX;
use sqlitedb::rusqlite::{OptionalExtension, params};

use crate::bot::durability::Tx;
use time::OffsetDateTime;

use super::super::error::{Changed, Error, Operation, TxError};
use super::super::{Store, sql, timestamp};

pub const MANUAL_REPLAY_CUTOFF: Duration = Duration::from_hours(144);

const MANUAL_REVIEW: &str = "manual_review";
const OPERATOR_REASON_BYTES: usize = 256;
const OPERATOR_ACTOR_BYTES: usize = 64;
const DISCARD_OBSERVED_STATES: [&str; 8] = [
    "queued",
    "preparing",
    "prepared",
    "sending",
    "handoff_completed",
    "failed",
    "outcome_unknown",
    "not_found",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManualReviewOutcome {
    Replayed,
    Discarded,
    CutoffExpired,
    InvalidOperatorMetadata,
    InvalidIrisState,
    NotManualReview,
    NotFound,
}

impl ManualReviewOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Replayed => "replayed",
            Self::Discarded => "discarded",
            Self::CutoffExpired => "cutoff_expired",
            Self::InvalidOperatorMetadata => "invalid_operator_metadata",
            Self::InvalidIrisState => "invalid_iris_state",
            Self::NotManualReview => "not_manual_review",
            Self::NotFound => "not_found",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperatorDecision {
    pub outbox_id: i64,
    pub actor: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManualReviewRow {
    pub id: i64,
    pub client_request_id: String,
    pub iris_request_id: String,
    pub attempts: u32,
    pub operator_replay_grants: u32,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub last_error: String,
}

pub(in crate::bot) struct ManualReviewDelivery {
    pub id: i64,
    pub provider: String,
    pub form: String,
    pub attempts: u32,
    pub operator_replay_grants: u32,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub evidence: String,
}

struct Target {
    in_manual_review: bool,
    official: bool,
    created_at_ms: i64,
    replay_grants: u32,
}

impl OperatorDecision {
    fn trimmed(&self) -> Self {
        Self {
            outbox_id: self.outbox_id,
            actor: self.actor.trim_matches(' ').to_owned(),
            reason: self.reason.trim_matches(' ').to_owned(),
        }
    }

    fn valid(&self) -> bool {
        let actor_ok = (1..=OPERATOR_ACTOR_BYTES).contains(&self.actor.len())
            && self.actor.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'@' | b'-')
            });
        actor_ok
            && !self.reason.is_empty()
            && self.reason.len() <= OPERATOR_REASON_BYTES
            && !self.reason.chars().any(char::is_control)
    }
}

impl Store {
    pub async fn grant_manual_replay(
        &self,
        decision: &OperatorDecision,
    ) -> Result<ManualReviewOutcome, Error> {
        let decision = decision.trimmed();
        self.write(move |tx, now| {
            let target = match load_target(tx, decision.outbox_id)? {
                Err(outcome) => return Ok(outcome),
                Ok(target) => target,
            };
            let cutoff = i64::try_from(MANUAL_REPLAY_CUTOFF.as_millis()).unwrap_or(i64::MAX);
            if now >= target.created_at_ms.saturating_add(cutoff) {
                return Ok(ManualReviewOutcome::CutoffExpired);
            }
            if !decision.valid() {
                return Ok(ManualReviewOutcome::InvalidOperatorMetadata);
            }
            grant_tx(tx, &decision, target.replay_grants + 1, now)?;
            Ok(ManualReviewOutcome::Replayed)
        })
        .await
        .map_err(|source| Error::write(Operation::GrantManualReplay, None, source))
    }

    pub async fn discard_manual_review(
        &self,
        decision: &OperatorDecision,
        observed_iris_state: &str,
    ) -> Result<ManualReviewOutcome, Error> {
        let decision = decision.trimmed();
        let observed = observed_iris_state.trim_matches(' ').to_owned();
        self.write(move |tx, now| {
            let target = match load_target(tx, decision.outbox_id)? {
                Ok(target) => target,
                Err(outcome) => return Ok(outcome),
            };
            if !decision.valid() {
                return Ok(ManualReviewOutcome::InvalidOperatorMetadata);
            }
            if target.official || !DISCARD_OBSERVED_STATES.contains(&observed.as_str()) {
                return Ok(ManualReviewOutcome::InvalidIrisState);
            }
            discard_tx(tx, &decision, &observed, now)?;
            Ok(ManualReviewOutcome::Discarded)
        })
        .await
        .map_err(|source| Error::write(Operation::DiscardManualReview, None, source))
    }

    pub(in crate::bot) async fn manual_review_deliveries(
        &self,
        limit: NonZeroU32,
    ) -> Result<Vec<ManualReviewDelivery>, Error> {
        self.read(move |connection, _| {
            connection
                .prepare_cached(sql::REPLY_OUTBOX_MANUAL_REVIEW_DELIVERIES)?
                .query_map(
                    params![limit.get(), ROOM_PREFIX, super::KAKAO_SUBMIT_UNCONFIRMED],
                    |row| {
                        Ok(ManualReviewDelivery {
                            id: row.get(0)?,
                            provider: row.get(1)?,
                            form: row.get(2)?,
                            attempts: row.get(3)?,
                            operator_replay_grants: row.get(4)?,
                            created_at: timestamp(5, row.get(5)?)?,
                            updated_at: timestamp(6, row.get(6)?)?,
                            evidence: row.get(7)?,
                        })
                    },
                )?
                .collect()
        })
        .await
        .map_err(|source| Error::read(Operation::ListManualReview, None, source))
    }

    pub async fn manual_review_rows(
        &self,
        limit: NonZeroU32,
    ) -> Result<Vec<ManualReviewRow>, Error> {
        self.read(move |connection, _| {
            connection
                .prepare_cached(sql::REPLY_OUTBOX_MANUAL_REVIEW_LIST)?
                .query_map([limit.get()], |row| {
                    Ok(ManualReviewRow {
                        id: row.get(0)?,
                        client_request_id: row.get(1)?,
                        iris_request_id: row.get(2)?,
                        attempts: row.get(3)?,
                        operator_replay_grants: row.get(4)?,
                        created_at: timestamp(5, row.get(5)?)?,
                        updated_at: timestamp(6, row.get(6)?)?,
                        last_error: row.get(7)?,
                    })
                })?
                .collect()
        })
        .await
        .map_err(|source| Error::read(Operation::ListManualReview, None, source))
    }
}

fn load_target(
    tx: &Tx<'_>,
    outbox_id: i64,
) -> Result<Result<Target, ManualReviewOutcome>, TxError> {
    let target = tx
        .query_row(
            sql::REPLY_OUTBOX_OPERATOR_TARGET,
            params![outbox_id, ROOM_PREFIX],
            |row| {
                Ok(Target {
                    in_manual_review: row.get::<_, String>(0)? == MANUAL_REVIEW,
                    created_at_ms: row.get(1)?,
                    replay_grants: row.get(2)?,
                    official: row.get(3)?,
                })
            },
        )
        .optional()?;
    Ok(match target {
        None => Err(ManualReviewOutcome::NotFound),
        Some(target) if !target.in_manual_review => Err(ManualReviewOutcome::NotManualReview),
        Some(target) => Ok(target),
    })
}

fn grant_tx(tx: &Tx<'_>, decision: &OperatorDecision, grant: u32, now: i64) -> Result<(), TxError> {
    tx.execute(
        sql::REPLY_OUTBOX_REPLAY_GRANT_AUDIT,
        params![
            decision.outbox_id,
            grant,
            decision.actor,
            decision.reason,
            now
        ],
    )?;
    let affected = tx.execute(
        sql::REPLY_OUTBOX_REPLAY_GRANT,
        params![decision.outbox_id, grant, now],
    )?;
    if affected != 1 {
        return Err(TxError::Changed(Changed::GrantLeftManualReview));
    }
    Ok(())
}

fn discard_tx(
    tx: &Tx<'_>,
    decision: &OperatorDecision,
    observed: &str,
    now: i64,
) -> Result<(), TxError> {
    tx.execute(
        sql::REPLY_OUTBOX_DISCARD_AUDIT,
        params![
            decision.outbox_id,
            observed,
            decision.actor,
            decision.reason,
            now
        ],
    )?;
    let affected = tx.execute(sql::REPLY_OUTBOX_DISCARD, params![decision.outbox_id, now])?;
    if affected != 1 {
        return Err(TxError::Changed(Changed::DiscardLeftManualReview));
    }
    Ok(())
}
