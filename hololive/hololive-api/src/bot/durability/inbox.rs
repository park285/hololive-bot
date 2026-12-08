use std::num::NonZeroU32;
use std::time::Duration;

use sqlitedb::rusqlite::types::Value;
use sqlitedb::rusqlite::{self, OptionalExtension, Transaction, params, params_from_iter};
use time::OffsetDateTime;
use workercontract::AdmissionResult;

use super::error::{Changed, Error, Invalid, Operation, TxError};
use super::identity::{self, TERMINAL_REASON_BYTES};
use super::{ReadyQueueSnapshot, Store, millis_duration, sql, timestamp};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxReleaseOutcome {
    NotOwned,
    Retried,
    Abandoned,
}

impl InboxReleaseOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotOwned => "not_owned",
            Self::Retried => "retried",
            Self::Abandoned => "abandoned",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxFailure {
    ProcessingFailed,
    CommandAlreadyClaimed,
    CommandClaimFailed,
    CommandClaimContextCanceled,
    CommandClaimContextDeadline,
}

impl InboxFailure {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProcessingFailed => "processing_failed",
            Self::CommandAlreadyClaimed => "command_already_claimed",
            Self::CommandClaimFailed => "command_claim_failed",
            Self::CommandClaimContextCanceled => "command_claim_context_canceled",
            Self::CommandClaimContextDeadline => "command_claim_context_deadline_exceeded",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxMessage {
    pub message_id: String,
    pub room_id: String,
    pub ordering_key: String,
    pub payload: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxClaim {
    pub message_id: String,
    pub room_id: String,
    pub ordering_key: String,
    pub payload: String,
    pub attempts: u32,
    pub lease_until: OffsetDateTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InboxRelease<'a> {
    pub message_id: &'a str,
    pub claim_token: &'a str,
    pub attempts: u32,
    pub max_attempts: NonZeroU32,
    pub retry_after: Duration,
    pub failure: InboxFailure,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InboxReclaim {
    pub requeued: u64,
    pub abandoned: u64,
}

#[derive(Clone, Debug)]
pub struct InboxRepository {
    store: Store,
}

struct Fence {
    message_id: String,
    claim_token: String,
}

struct Retry {
    fence: Fence,
    delay_ms: i64,
    reason: &'static str,
    attempts: u32,
}

impl Fence {
    fn new(message_id: &str, claim_token: &str) -> Result<Self, Invalid> {
        Ok(Self {
            message_id: identity::message_id(message_id)?,
            claim_token: identity::claim_token(claim_token)?.to_owned(),
        })
    }
}

impl InboxRepository {
    pub const fn new(store: Store) -> Self {
        Self { store }
    }

    #[must_use]
    pub fn within(&self, budget: Duration) -> Self {
        Self::new(self.store.within(budget))
    }

    pub async fn ready_snapshot(&self) -> Result<ReadyQueueSnapshot, Error> {
        self.store
            .read(|connection, now| {
                connection.query_row(&sql::INBOX_READY_SNAPSHOT, [now], |row| {
                    Ok(ReadyQueueSnapshot {
                        depth: u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0),
                        oldest_age: millis_duration(row.get(1)?),
                    })
                })
            })
            .await
            .map_err(|source| Error::read(Operation::SnapshotInbox, None, source))
    }

    pub async fn admit(&self, message: &InboxMessage) -> Result<AdmissionResult, Error> {
        let message = normalize(message)?;
        let message_id = message.message_id.clone();
        match self
            .store
            .write(move |tx, now| admit_tx(tx, &message, now))
            .await
        {
            Ok(true) => Ok(AdmissionResult::Accepted),
            Ok(false) => Ok(AdmissionResult::Duplicate),
            Err(source) => {
                let operation = if matches!(source, sqlitedb::WriteError::CommitUnknown(_)) {
                    Operation::CommitAdmission
                } else {
                    Operation::AdmitInbox
                };
                Err(Error::write(operation, Some(&message_id), source))
            }
        }
    }

    pub async fn claim(
        &self,
        claim_token: &str,
        lease: Duration,
    ) -> Result<Option<InboxClaim>, Error> {
        let token = identity::claim_token(claim_token)?.to_owned();
        let lease_ms = identity::millis("lease duration", lease)?;
        self.store
            .write(move |tx, now| {
                tx.query_row(&sql::INBOX_CLAIM, params![now, token, lease_ms], |row| {
                    Ok(InboxClaim {
                        message_id: row.get(0)?,
                        room_id: row.get(1)?,
                        ordering_key: row.get(2)?,
                        payload: row.get(3)?,
                        attempts: row.get(4)?,
                        lease_until: timestamp(5, row.get(5)?)?,
                    })
                })
                .optional()
                .map_err(TxError::from)
            })
            .await
            .map_err(|source| Error::write(Operation::ClaimInbox, None, source))
    }

    pub async fn complete(&self, message_id: &str, claim_token: &str) -> Result<bool, Error> {
        let fence = Fence::new(message_id, claim_token)?;
        let message_id = fence.message_id.clone();
        self.settle_terminal(&message_id, sql::INBOX_COMPLETE, move |now| {
            vec![
                fence.message_id.into(),
                fence.claim_token.into(),
                now.into(),
            ]
        })
        .await
        .map_err(|source| Error::write(Operation::CompleteInbox, Some(&message_id), source))
    }

    pub async fn release(&self, release: &InboxRelease<'_>) -> Result<InboxReleaseOutcome, Error> {
        let fence = Fence::new(release.message_id, release.claim_token)?;
        if release.attempts == 0 {
            return Err(Invalid::ZeroAttempts.into());
        }
        let retry_ms = identity::millis("retry delay", release.retry_after)?;
        let message_id = fence.message_id.clone();
        let reason = release.failure.as_str();
        let attempts = release.attempts;
        let outcome = if attempts < release.max_attempts.get() {
            self.release_for_retry(Retry {
                fence,
                delay_ms: retry_ms,
                reason,
                attempts,
            })
            .await
        } else {
            self.settle_terminal(&message_id, sql::INBOX_RELEASE, move |now| {
                vec![
                    fence.message_id.into(),
                    fence.claim_token.into(),
                    now.into(),
                    retry_ms.into(),
                    reason.to_owned().into(),
                    i64::from(attempts).into(),
                ]
            })
            .await
            .map(|applied| applied.then_some(InboxReleaseOutcome::Abandoned))
        };
        outcome
            .map(|outcome| outcome.unwrap_or(InboxReleaseOutcome::NotOwned))
            .map_err(|source| Error::write(Operation::ReleaseInbox, Some(&message_id), source))
    }

    async fn release_for_retry(
        &self,
        retry: Retry,
    ) -> Result<Option<InboxReleaseOutcome>, sqlitedb::WriteError<TxError>> {
        self.store
            .write(move |tx, now| {
                let Retry {
                    fence,
                    delay_ms: retry_ms,
                    reason,
                    attempts,
                } = retry;
                tx.query_row(
                    sql::INBOX_RELEASE_RETRY,
                    params![
                        fence.message_id,
                        fence.claim_token,
                        now,
                        retry_ms,
                        reason,
                        attempts
                    ],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map(|key| key.map(|_| InboxReleaseOutcome::Retried))
                .map_err(TxError::from)
            })
            .await
    }

    pub async fn abandon(
        &self,
        message_id: &str,
        claim_token: &str,
        reason: &str,
    ) -> Result<bool, Error> {
        let fence = Fence::new(message_id, claim_token)?;
        let reason = identity::clamp_column_text(
            identity::required("terminal reason", reason)?,
            TERMINAL_REASON_BYTES,
        );
        let message_id = fence.message_id.clone();
        self.settle_terminal(&message_id, sql::INBOX_ABANDON, move |now| {
            vec![
                fence.message_id.into(),
                fence.claim_token.into(),
                now.into(),
                reason.into(),
            ]
        })
        .await
        .map_err(|source| Error::write(Operation::AbandonInbox, Some(&message_id), source))
    }

    pub async fn heartbeat(
        &self,
        message_id: &str,
        claim_token: &str,
        lease: Duration,
    ) -> Result<Option<OffsetDateTime>, Error> {
        let fence = Fence::new(message_id, claim_token)?;
        let lease_ms = identity::millis("lease duration", lease)?;
        let message_id = fence.message_id.clone();
        self.store
            .write(move |tx, now| {
                tx.query_row(
                    sql::INBOX_HEARTBEAT,
                    params![fence.message_id, fence.claim_token, now, lease_ms],
                    |row| timestamp(0, row.get(0)?),
                )
                .optional()
                .map_err(TxError::from)
            })
            .await
            .map_err(|source| Error::write(Operation::HeartbeatInbox, Some(&message_id), source))
    }

    pub async fn reclaim_expired(
        &self,
        max_attempts: NonZeroU32,
        batch: NonZeroU32,
    ) -> Result<InboxReclaim, Error> {
        self.store
            .write(move |tx, now| reclaim_tx(tx, max_attempts.get(), batch.get(), now))
            .await
            .map_err(|source| Error::write(Operation::ReclaimInbox, None, source))
    }

    async fn settle_terminal(
        &self,
        message_id: &str,
        statement: &'static str,
        params: impl FnOnce(i64) -> Vec<Value> + Send + 'static,
    ) -> Result<bool, sqlitedb::WriteError<TxError>> {
        let message_id = message_id.to_owned();
        self.store
            .write(move |tx, now| {
                let ordering_key = tx
                    .query_row(statement, params_from_iter(params(now)), |row| {
                        row.get::<_, String>(0)
                    })
                    .optional()?;
                let Some(ordering_key) = ordering_key else {
                    return Ok(false);
                };
                advance_head(tx, &ordering_key, &message_id, now)?;
                Ok(true)
            })
            .await
    }
}

fn normalize(message: &InboxMessage) -> Result<InboxMessage, Invalid> {
    Ok(InboxMessage {
        message_id: identity::message_id(&message.message_id)?,
        room_id: identity::room_id(&message.room_id)?.to_owned(),
        ordering_key: identity::ordering_key(&message.ordering_key)?.to_owned(),
        payload: identity::payload(&message.payload)?.to_owned(),
    })
}

fn admit_tx(tx: &Transaction<'_>, message: &InboxMessage, now: i64) -> Result<bool, TxError> {
    let inserted = tx.prepare_cached(sql::INBOX_ADMIT)?.execute(params![
        message.message_id,
        message.room_id,
        message.ordering_key,
        message.payload,
        now
    ])?;
    if inserted == 0 {
        return Ok(false);
    }
    tx.prepare_cached(sql::INBOX_INSTALL_HEAD)?
        .execute(params![message.ordering_key, message.message_id, now])?;
    Ok(true)
}

fn reclaim_tx(
    tx: &Transaction<'_>,
    max_attempts: u32,
    batch: u32,
    now: i64,
) -> Result<InboxReclaim, TxError> {
    let candidates = tx
        .prepare_cached(sql::INBOX_RECLAIM_CANDIDATES)?
        .query_map(params![now, batch], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, u32>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut reclaim = InboxReclaim::default();
    for (id, attempts) in candidates {
        let exhausted = attempts >= max_attempts;
        let statement = if exhausted {
            sql::INBOX_RECLAIM_DEAD
        } else {
            sql::INBOX_RECLAIM_RETRY
        };
        let (message_id, ordering_key) = tx
            .query_row(statement, params![id, attempts, now], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .optional()?
            .ok_or(TxError::Changed(Changed::InboxReclaimCandidate))?;
        if exhausted {
            advance_head(tx, &ordering_key, &message_id, now)?;
            reclaim.abandoned += 1;
        } else {
            reclaim.requeued += 1;
        }
    }
    Ok(reclaim)
}

fn advance_head(
    tx: &Transaction<'_>,
    ordering_key: &str,
    settled_message_id: &str,
    now: i64,
) -> Result<(), rusqlite::Error> {
    let successor = tx
        .query_row(
            sql::INBOX_HEAD_SUCCESSOR,
            params![ordering_key, settled_message_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    match successor {
        None => tx.execute(
            sql::INBOX_HEAD_REMOVE,
            params![ordering_key, settled_message_id],
        ),
        Some(successor) => tx.execute(
            sql::INBOX_HEAD_ADVANCE,
            params![ordering_key, settled_message_id, successor, now],
        ),
    }
    .map(drop)
}
