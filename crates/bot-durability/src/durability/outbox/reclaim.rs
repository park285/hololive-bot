use std::num::NonZeroU32;

use hololive_shared::kakaobot::ROOM_PREFIX;
use sqlitedb::rusqlite::params;

use crate::durability::connection::Tx;

use super::super::error::{Changed, Error, Operation, TxError};
use super::super::sql;
use super::{ReplyOutboxRepository, ReplyPolicy, review_reason};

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
    pub(in super::super) window_closed: bool,
    official: bool,
}

impl ReplyOutboxRepository {
    pub async fn reclaim_expired(&self, batch: NonZeroU32) -> Result<ReplyOutboxReclaim, Error> {
        let policy = self.policy;
        self.store
            .write(move |tx, now| {
                let candidates = expired_candidates(tx, now, batch.get(), policy)?;
                apply(tx, &candidates, policy, now)
            })
            .await
            .map_err(|source| Error::write(Operation::ReclaimReplies, None, source))
    }
}

pub(in super::super) fn expired_candidates(
    tx: &Tx<'_>,
    now: i64,
    batch: u32,
    policy: ReplyPolicy,
) -> Result<Vec<Candidate>, TxError> {
    tx.prepare_cached(&sql::REPLY_OUTBOX_RECLAIM_CANDIDATES)?
        .query_map(
            params![
                now,
                batch,
                policy.replay_horizon_ms,
                policy.manual_replay_cutoff_ms,
                ROOM_PREFIX
            ],
            |row| {
                Ok(Candidate {
                    id: row.get(0)?,
                    attempts: row.get(1)?,
                    operator_replay_grants: row.get(2)?,
                    window_closed: row.get(3)?,
                    official: row.get(4)?,
                })
            },
        )?
        .collect::<Result<Vec<_>, _>>()
        .map_err(TxError::from)
}

pub(in super::super) fn apply(
    tx: &Tx<'_>,
    candidates: &[Candidate],
    policy: ReplyPolicy,
    now: i64,
) -> Result<ReplyOutboxReclaim, TxError> {
    let mut result = ReplyOutboxReclaim::default();
    for candidate in candidates {
        let retry = !candidate.official
            && !candidate.window_closed
            && u64::from(candidate.attempts)
                < u64::from(policy.max_attempts.get())
                    + u64::from(candidate.operator_replay_grants);
        let affected = if retry {
            result.requeued += 1;
            tx.execute(
                &sql::REPLY_OUTBOX_RECLAIM_REQUEUE,
                params![
                    now,
                    candidate.id,
                    policy.replay_horizon_ms,
                    policy.manual_replay_cutoff_ms
                ],
            )?
        } else {
            result.safety_manual_review += 1;
            tx.execute(
                sql::REPLY_OUTBOX_RECLAIM_REVIEW,
                params![candidate.id, now, review_reason(candidate.official)],
            )?
        };
        if affected != 1 {
            return Err(TxError::Changed(Changed::ReplyReclaimSnapshot));
        }
    }
    Ok(result)
}
