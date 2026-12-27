use std::num::NonZeroU32;
use std::time::Duration;

use bytes::Bytes;
use hololive_shared::kakaobot::ROOM_PREFIX;
use sqlitedb::WriteError;
use sqlitedb::rusqlite::types::Value;
use sqlitedb::rusqlite::{params, params_from_iter};

use crate::durability::Tx;

use super::error::{Changed, Error, Invalid, Operation, TxError};
use super::identity::{self, LAST_ERROR_BYTES};
use super::{ReadyQueueSnapshot, Store, millis_duration, sql};

mod handoff;
pub(super) mod media;
mod operator;
pub(super) mod reclaim;
pub(super) mod selection;

pub use handoff::{HandoffStatus, ReplyHandoffClaim, ReplyHandoffSettlement};
pub use operator::ManualReviewDelivery;
pub use operator::{MANUAL_REPLAY_CUTOFF, ManualReviewOutcome, ManualReviewRow, OperatorDecision};
pub use reclaim::ReplyOutboxReclaim;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyInsertOutcome {
    Inserted,
    AlreadyRecorded,
    PayloadDiverged,
}

impl ReplyInsertOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inserted => "inserted",
            Self::AlreadyRecorded => "already_recorded",
            Self::PayloadDiverged => "payload_diverged",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitStatus {
    Delivered,
    RetryablePreDispatch,
    OutcomeUnknown,
    Dead,
    PermanentConflict,
    ManualReview,
}

impl SubmitStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Delivered => "handoff_completed",
            Self::RetryablePreDispatch => "retryable_pre_dispatch",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::Dead => "dead",
            Self::PermanentConflict => "permanent_conflict",
            Self::ManualReview => "manual_review",
        }
    }

    const fn statement(self) -> &'static str {
        match self {
            Self::RetryablePreDispatch | Self::OutcomeUnknown => sql::REPLY_OUTBOX_SETTLE_RETRY,
            Self::Delivered | Self::Dead | Self::PermanentConflict => {
                sql::REPLY_OUTBOX_SETTLE_TERMINAL
            }
            Self::ManualReview => sql::REPLY_OUTBOX_SETTLE,
        }
    }

    const fn retries(self) -> bool {
        matches!(self, Self::RetryablePreDispatch | Self::OutcomeUnknown)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyPolicy {
    max_attempts: NonZeroU32,
    replay_horizon_ms: i64,
    manual_replay_cutoff_ms: i64,
}

impl ReplyPolicy {
    pub fn new(
        max_attempts: NonZeroU32,
        automatic_replay_horizon: Duration,
    ) -> Result<Self, Invalid> {
        Ok(Self {
            max_attempts,
            replay_horizon_ms: identity::millis(
                "automatic replay horizon",
                automatic_replay_horizon,
            )?,
            manual_replay_cutoff_ms: identity::millis(
                "manual replay cutoff",
                MANUAL_REPLAY_CUTOFF,
            )?,
        })
    }

    pub const fn max_attempts(self) -> NonZeroU32 {
        self.max_attempts
    }

    pub fn automatic_replay_horizon(self) -> Duration {
        millis_duration(self.replay_horizon_ms)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyOutboxEntry {
    pub message_id: String,
    pub phase: String,
    pub ordinal: u64,
    pub room_id: String,
    pub payload: String,
    pub images: Vec<Bytes>,
    pub client_request_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyOutboxClaim {
    pub id: i64,
    pub message_id: String,
    pub phase: String,
    pub ordinal: u64,
    pub room_id: String,
    pub payload: String,
    pub images: Vec<Bytes>,
    pub client_request_id: String,
    pub attempts: u32,
    pub operator_replay_grants: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrisAvailability {
    Ready,
    Probe,
    Unavailable,
}

pub enum ReplyClaimStep {
    Empty,
    Reviewed,
    ProbeIris,
    Claimed(ReplyOutboxClaim),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyOutboxSettlement<'a> {
    pub id: i64,
    pub claim_token: &'a str,
    pub status: SubmitStatus,
    pub last_error: &'a str,
    pub retry_after: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyAcceptance<'a> {
    pub id: i64,
    pub claim_token: &'a str,
    pub iris_request_id: &'a str,
    pub first_check: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyOutboxManualReviewStats {
    pub backlog: u64,
    pub oldest_age: Duration,
}

#[derive(Clone, Debug)]
pub struct ReplyOutboxRepository {
    store: Store,
    policy: ReplyPolicy,
}

struct Normalized {
    entry: ReplyOutboxEntry,
    ordinal: i64,
    payload_hash: String,
}

impl ReplyOutboxRepository {
    pub const fn new(store: Store, policy: ReplyPolicy) -> Self {
        Self { store, policy }
    }

    pub const fn policy(&self) -> ReplyPolicy {
        self.policy
    }

    pub async fn ready_snapshot(&self) -> Result<ReadyQueueSnapshot, Error> {
        let policy = self.policy;
        self.store
            .read(move |connection, now| {
                connection.query_row(
                    &sql::REPLY_OUTBOX_READY_SNAPSHOT,
                    params![
                        now,
                        policy.max_attempts.get(),
                        policy.replay_horizon_ms,
                        policy.manual_replay_cutoff_ms,
                        ROOM_PREFIX
                    ],
                    |row| {
                        Ok(ReadyQueueSnapshot {
                            depth: u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0),
                            oldest_age: millis_duration(row.get(1)?),
                        })
                    },
                )
            })
            .await
            .map_err(|source| Error::read(Operation::SnapshotReplies, None, source))
    }

    pub async fn insert(&self, entry: &ReplyOutboxEntry) -> Result<ReplyInsertOutcome, Error> {
        let normalized = normalize(entry)?;
        let message_id = normalized.entry.message_id.clone();
        self.store
            .write(move |tx, now| insert_tx(tx, &normalized, now))
            .await
            .map_err(|source| Error::write(Operation::InsertReply, Some(&message_id), source))
    }

    pub async fn insert_pair(
        &self,
        entries: &[ReplyOutboxEntry; 2],
    ) -> Result<[ReplyInsertOutcome; 2], Error> {
        let [first, second] = entries;
        let pair = [normalize(first)?, normalize(second)?];
        self.store
            .write(move |tx, now| {
                let first = insert_tx(tx, &pair[0], now)?;
                let second = insert_tx(tx, &pair[1], now)?;
                Ok([first, second])
            })
            .await
            .map_err(|source| Error::write(Operation::InsertReply, Some(&first.message_id), source))
    }

    pub async fn claim(
        &self,
        claim_token: &str,
        lease: Duration,
    ) -> Result<Option<ReplyOutboxClaim>, Error> {
        Ok(
            match self
                .claim_step(claim_token, lease, || Some(IrisAvailability::Ready))
                .await?
            {
                ReplyClaimStep::Claimed(claim) => Some(claim),
                ReplyClaimStep::Empty | ReplyClaimStep::Reviewed | ReplyClaimStep::ProbeIris => {
                    None
                }
            },
        )
    }

    pub async fn claim_step(
        &self,
        claim_token: &str,
        lease: Duration,
        iris: impl Fn() -> Option<IrisAvailability> + Send + 'static,
    ) -> Result<ReplyClaimStep, Error> {
        let token = identity::claim_token(claim_token)?.to_owned();
        let lease_ms = identity::millis("lease duration", lease)?;
        let policy = self.policy;
        self.store
            .write(move |tx, now| claim_tx(tx, policy, &token, [now, lease_ms], iris))
            .await
            .map_err(|source| Error::write(Operation::ClaimReply, None, source))
    }

    pub async fn settle(&self, settlement: &ReplyOutboxSettlement<'_>) -> Result<bool, Error> {
        let token = identity::claim_token(settlement.claim_token)?.to_owned();
        let status = settlement.status;
        let mut args: Vec<Value> = vec![
            settlement.id.into(),
            token.into(),
            status.as_str().to_owned().into(),
            identity::clamp_column_text(settlement.last_error, LAST_ERROR_BYTES).into(),
        ];
        let retry_ms = status
            .retries()
            .then(|| identity::retry_millis("retry delay", settlement.retry_after))
            .transpose()?;
        self.exec_one(status.statement(), move |now| {
            args.push(now.into());
            args.extend(retry_ms.map(Value::from));
            args
        })
        .await
        .map_err(|source| Error::write(Operation::SettleReply, None, source))
    }

    pub async fn settle_accepted(&self, acceptance: &ReplyAcceptance<'_>) -> Result<bool, Error> {
        let token = identity::claim_token(acceptance.claim_token)?.to_owned();
        let request_id =
            identity::required("iris request id", acceptance.iris_request_id)?.to_owned();
        let first_check_ms = identity::millis("first handoff check delay", acceptance.first_check)?;
        let id = acceptance.id;
        self.exec_one(sql::REPLY_OUTBOX_SETTLE_ACCEPTED, move |now| {
            vec![
                id.into(),
                token.into(),
                request_id.into(),
                now.into(),
                first_check_ms.into(),
            ]
        })
        .await
        .map_err(|source| Error::write(Operation::SettleReplyAccepted, None, source))
    }

    pub async fn manual_review_stats(&self) -> Result<ReplyOutboxManualReviewStats, Error> {
        self.store
            .read(|connection, now| {
                connection.query_row(sql::REPLY_OUTBOX_MANUAL_REVIEW_STATS, [now], |row| {
                    Ok(ReplyOutboxManualReviewStats {
                        backlog: u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0),
                        oldest_age: millis_duration(row.get(1)?),
                    })
                })
            })
            .await
            .map_err(|source| Error::read(Operation::ObserveManualReview, None, source))
    }

    async fn exec_one(
        &self,
        statement: &'static str,
        args: impl FnOnce(i64) -> Vec<Value> + Send + 'static,
    ) -> Result<bool, WriteError<TxError>> {
        self.store
            .write(move |tx, now| {
                tx.execute(statement, params_from_iter(args(now)))
                    .map(|affected| affected == 1)
                    .map_err(TxError::from)
            })
            .await
    }
}

fn normalize(entry: &ReplyOutboxEntry) -> Result<Normalized, Invalid> {
    let message_id = identity::message_id(&entry.message_id)?;
    let phase = identity::phase(&entry.phase)?.to_owned();
    let room_id = identity::room_id(&entry.room_id)?.to_owned();
    let client_request_id = identity::client_request_id(&entry.client_request_id)?.to_owned();
    let ordinal = i64::try_from(entry.ordinal).map_err(|_| Invalid::OrdinalOutOfRange)?;
    if entry.images.iter().any(Bytes::is_empty) {
        return Err(Invalid::Empty("reply image"));
    }
    let payload = identity::payload(&entry.payload)?.to_owned();
    let payload_hash = media::fingerprint(&payload, &entry.images);
    Ok(Normalized {
        entry: ReplyOutboxEntry {
            message_id,
            phase,
            ordinal: entry.ordinal,
            room_id,
            payload,
            images: entry.images.clone(),
            client_request_id,
        },
        ordinal,
        payload_hash,
    })
}

fn insert_tx(
    tx: &Tx<'_>,
    normalized: &Normalized,
    now: i64,
) -> Result<ReplyInsertOutcome, TxError> {
    let entry = &normalized.entry;
    let inserted = tx
        .prepare_cached(sql::REPLY_OUTBOX_INSERT)?
        .execute(params![
            entry.message_id,
            entry.phase,
            normalized.ordinal,
            entry.room_id,
            entry.payload,
            normalized.payload_hash,
            entry.client_request_id,
            now,
            media::to_sql_count(entry.images.len())?
        ])?;
    if inserted == 1 {
        media::insert(tx, tx.last_insert_rowid(), &entry.images)?;
        return Ok(ReplyInsertOutcome::Inserted);
    }
    let (recorded_hash, recorded_request_id, legacy_receipt) = tx.query_row(
        sql::REPLY_OUTBOX_CONFLICT,
        params![entry.message_id, entry.phase, normalized.ordinal],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
            ))
        },
    )?;
    if recorded_request_id == entry.client_request_id
        && (recorded_hash == normalized.payload_hash
            || (legacy_receipt
                && media::matches_legacy_receipt(&entry.payload, &entry.images, &recorded_hash)))
    {
        Ok(ReplyInsertOutcome::AlreadyRecorded)
    } else {
        Ok(ReplyInsertOutcome::PayloadDiverged)
    }
}

const KAKAO_SUBMIT_UNCONFIRMED: &str = "kakao_submit_outcome_unknown";

const fn review_reason(official_unconfirmed: bool) -> &'static str {
    if official_unconfirmed {
        KAKAO_SUBMIT_UNCONFIRMED
    } else {
        "automatic replay safety boundary reached"
    }
}

enum Preparation {
    Review(&'static str),
    ProbeIris,
    Ready(String, Option<(i64, String)>, bool),
}

fn claim_tx(
    tx: &Tx<'_>,
    policy: ReplyPolicy,
    token: &str,
    [now, lease_ms]: [i64; 2],
    availability: impl Fn() -> Option<IrisAvailability>,
) -> Result<ReplyClaimStep, TxError> {
    let Some(iris) = availability() else {
        return Ok(ReplyClaimStep::Empty);
    };
    let Some(id) = selection::candidate(tx, now, iris)? else {
        return Ok(ReplyClaimStep::Empty);
    };
    let candidate = tx.query_row(
        &sql::REPLY_OUTBOX_CLAIM_POLICY,
        params![
            now,
            policy.max_attempts.get(),
            policy.replay_horizon_ms,
            policy.manual_replay_cutoff_ms,
            ROOM_PREFIX,
            id
        ],
        |row| {
            let unsafe_attempt: bool = row.get(0)?;
            let unconfirmed: bool = row.get(1)?;
            if unsafe_attempt || unconfirmed {
                return Ok(Preparation::Review(review_reason(unconfirmed)));
            }
            let Some(count) = row.get::<_, Option<i64>>(2)? else {
                return Ok(Preparation::Review("invalid_reply_media"));
            };
            let official = row.get::<_, bool>(5)?;
            if !official && iris != IrisAvailability::Ready {
                return Ok(Preparation::ProbeIris);
            }
            let media = match count {
                0 => None,
                _ => Some((count, row.get::<_, String>(4)?)),
            };
            Ok(Preparation::Ready(row.get(3)?, media, official))
        },
    )?;
    let (payload, media, official) = match candidate {
        Preparation::Ready(payload, media, official) => (payload, media, official),
        Preparation::Review(reason) => return review_candidate(tx, id, now, reason),
        Preparation::ProbeIris => return Ok(ReplyClaimStep::ProbeIris),
    };
    let images = if let Some((count, hash)) = media {
        match media::load(tx, id, count) {
            Ok(images) if media::fingerprint(&payload, &images) == hash => images,
            Ok(_) | Err(TxError::InvalidReplyMedia) => {
                return review_candidate(tx, id, now, "invalid_reply_media");
            }
            Err(error) => return Err(error),
        }
    } else {
        Vec::new()
    };
    let Some(current) = availability() else {
        return Ok(ReplyClaimStep::Empty);
    };
    if !official && current != IrisAvailability::Ready {
        return Ok(ReplyClaimStep::ProbeIris);
    }
    let claim = tx.query_row(
        sql::REPLY_OUTBOX_CLAIM,
        params![id, token, now, lease_ms],
        |row| ReplyOutboxClaim::read(row, payload, images),
    )?;
    Ok(ReplyClaimStep::Claimed(claim))
}

fn review_candidate(
    tx: &Tx<'_>,
    id: i64,
    now: i64,
    reason: &str,
) -> Result<ReplyClaimStep, TxError> {
    if tx.execute(
        sql::REPLY_OUTBOX_CLAIM_SAFETY_REVIEW,
        params![id, now, reason],
    )? != 1
    {
        return Err(TxError::Changed(Changed::ReplyClaimCandidate));
    }
    Ok(ReplyClaimStep::Reviewed)
}

impl ReplyOutboxClaim {
    fn read(
        row: &sqlitedb::rusqlite::Row<'_>,
        payload: String,
        images: Vec<Bytes>,
    ) -> sqlitedb::rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            message_id: row.get(1)?,
            phase: row.get(2)?,
            ordinal: u64::try_from(row.get::<_, i64>(3)?).map_err(|error| {
                sqlitedb::rusqlite::Error::FromSqlConversionFailure(
                    3,
                    sqlitedb::rusqlite::types::Type::Integer,
                    Box::new(error),
                )
            })?,
            room_id: row.get(4)?,
            payload,
            images,
            client_request_id: row.get(5)?,
            attempts: row.get(6)?,
            operator_replay_grants: row.get(7)?,
        })
    }
}
