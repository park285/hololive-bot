use std::num::NonZeroU32;

use sqlitedb::rusqlite::{Transaction, params};

use super::super::error::{Changed, Error, Operation, TxError};
use super::super::sql;
use super::{ReplyOutboxRepository, ReplyPolicy};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplyOutboxReclaim {
    pub requeued: u64,
    pub safety_manual_review: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Candidate {
    pub(in super::super) id: i64,
    pub(in super::super) attempts: u32,
    pub(in super::super) operator_replay_grants: u32,
    pub(in super::super) horizon_expired: bool,
}

impl ReplyOutboxRepository {
    pub async fn reclaim_expired(&self, batch: NonZeroU32) -> Result<ReplyOutboxReclaim, Error> {
        let policy = self.policy;
        self.store
            .write(move |tx, now| {
                let candidates =
                    expired_candidates(tx, now, batch.get(), policy.replay_horizon_ms)?;
                apply(tx, &candidates, policy, now)
            })
            .await
            .map_err(|source| Error::write(Operation::ReclaimReplies, None, source))
    }
}

pub(in super::super) fn expired_candidates(
    tx: &Transaction<'_>,
    now: i64,
    batch: u32,
    horizon_ms: i64,
) -> Result<Vec<Candidate>, TxError> {
    tx.prepare_cached(sql::REPLY_OUTBOX_RECLAIM_CANDIDATES)?
        .query_map(params![now, batch, horizon_ms], |row| {
            Ok(Candidate {
                id: row.get(0)?,
                attempts: row.get(1)?,
                operator_replay_grants: row.get(2)?,
                horizon_expired: row.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(TxError::from)
}

pub(in super::super) fn apply(
    tx: &Transaction<'_>,
    candidates: &[Candidate],
    policy: ReplyPolicy,
    now: i64,
) -> Result<ReplyOutboxReclaim, TxError> {
    let mut result = ReplyOutboxReclaim::default();
    for candidate in candidates {
        let retry = !candidate.horizon_expired
            && u64::from(candidate.attempts)
                < u64::from(policy.max_attempts.get())
                    + u64::from(candidate.operator_replay_grants);
        let affected = if retry {
            result.requeued += 1;
            tx.execute(
                sql::REPLY_OUTBOX_RECLAIM_REQUEUE,
                params![candidate.id, now, policy.replay_horizon_ms],
            )?
        } else {
            result.safety_manual_review += 1;
            tx.execute(sql::REPLY_OUTBOX_RECLAIM_REVIEW, params![candidate.id, now])?
        };
        if affected != 1 {
            return Err(TxError::Changed(Changed::ReplyReclaimSnapshot));
        }
    }
    Ok(result)
}
