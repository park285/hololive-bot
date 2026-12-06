use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres::{Querier, Row, Statement};

use super::apply::RETRY_LIMIT;
use super::{
    ApplyError, ApplyOutcome, ApplyResult, CommitAdjudication, Outbox, Store, StoreError, column,
    millis, parsed, truncated,
};
use crate::youtube::OutboxStatus;

const CLAIM: Statement = Statement::asset(include_str!("../queries/fanout_claim.sql"));
const INSERT_CHILDREN: Statement =
    Statement::asset(include_str!("../queries/fanout_insert_children.sql"));
const LOAD_OUTBOX: Statement = Statement::asset(include_str!("../queries/fanout_load_outbox.sql"));
const LOAD_CHILDREN: Statement =
    Statement::asset(include_str!("../queries/fanout_load_children.sql"));
const RELEASE: Statement = Statement::asset(include_str!("../queries/fanout_release_outbox.sql"));
const COMPLETE_NO_TARGETS: Statement =
    Statement::asset(include_str!("../queries/fanout_complete_no_targets.sql"));
const FAIL: Statement = Statement::asset(include_str!("../queries/fanout_fail.sql"));
const REVIVE: Statement = Statement::asset(include_str!("../queries/fanout_revive_failed.sql"));
const CLEANUP: Statement = Statement::asset(include_str!("../queries/fanout_cleanup_expired.sql"));
const PAUSED: Statement = Statement::asset(include_str!("../queries/paused_rooms.sql"));
const SUBSCRIBERS: Statement = Statement::asset(include_str!("../queries/fanout_subscribers.sql"));

const MATERIALIZE: &str = "materialize fanout";
const FAIL_ACTION: &str = "apply fanout failure";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audience<'a> {
    Channel,
    Members {
        unit_matched: bool,
        hosts: &'a [String],
    },
}

impl Audience<'_> {
    fn admits(self, host_id: &str) -> bool {
        match self {
            Self::Channel => true,
            Self::Members {
                unit_matched,
                hosts,
            } => {
                host_id.is_empty()
                    || (unit_matched
                        && (hosts.is_empty() || hosts.iter().any(|host| host == host_id)))
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FanoutTargets {
    pub rooms: Vec<String>,
    pub suppressed: HashSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FanoutReport {
    pub result: ApplyResult,
    pub delivery_count: usize,
    pub no_targets: bool,
    pub paused: usize,
    pub suppressed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FanoutState {
    status: OutboxStatus,
    attempt_count: i32,
    locked_at: Option<SystemTime>,
    sent_at: Option<SystemTime>,
    terminal_at: Option<SystemTime>,
    error: String,
    children: Vec<String>,
}

impl FanoutState {
    fn decode(row: &Row, children: Vec<String>) -> Result<Self, StoreError> {
        Ok(Self {
            status: parsed(row, 0, "outbox status", |s| s.parse::<OutboxStatus>().ok())?,
            attempt_count: column(row, 1)?,
            locked_at: column(row, 3)?,
            sent_at: column(row, 4)?,
            terminal_at: column(row, 5)?,
            error: column(row, 6)?,
            children,
        })
    }

    fn claimed_by(&self, outbox: &Outbox) -> bool {
        self.status == OutboxStatus::Pending && self.locked_at == outbox.locked_at
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Envelope {
    Pre,
    Post,
    Missing,
    Mixed,
    Conflict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Failing {
    status: OutboxStatus,
    attempt_count: i32,
    delay: Duration,
    terminal: bool,
    reason: String,
}

impl Failing {
    fn after(config: &super::Config, outbox: &Outbox, reason: &str) -> Self {
        let attempt_count = outbox.attempt_count + 1;
        let attempts = u32::try_from(attempt_count).unwrap_or(u32::MAX);
        let terminal = attempts >= config.max_retries;
        Self {
            status: if terminal {
                OutboxStatus::Failed
            } else {
                OutboxStatus::Pending
            },
            attempt_count,
            delay: config.retry_backoff * attempts,
            terminal,
            reason: truncated(reason),
        }
    }
}

fn materialize_envelope(
    state: Option<&FanoutState>,
    outbox: &Outbox,
    targets: &[String],
) -> Envelope {
    let Some(state) = state else {
        return Envelope::Missing;
    };
    let untouched = state.claimed_by(outbox) && state.children.is_empty();
    let done = if targets.is_empty() {
        state.status == OutboxStatus::Sent
            && state.locked_at.is_none()
            && state.sent_at.is_some()
            && state.terminal_at.is_some()
            && state.children.is_empty()
    } else {
        state.status == OutboxStatus::Pending
            && state.locked_at.is_none()
            && state.children == targets
    };
    if done {
        Envelope::Post
    } else if untouched {
        Envelope::Pre
    } else if !targets.is_empty() && !state.children.is_empty() {
        Envelope::Mixed
    } else {
        Envelope::Conflict
    }
}

fn failure_envelope(state: Option<&FanoutState>, outbox: &Outbox, next: &Failing) -> Envelope {
    let Some(state) = state else {
        return Envelope::Missing;
    };
    if !state.children.is_empty() {
        return Envelope::Conflict;
    }
    let done = state.status == next.status
        && state.attempt_count == next.attempt_count
        && state.locked_at.is_none()
        && state.sent_at.is_none()
        && state.terminal_at.is_some() == next.terminal
        && state.error == next.reason;
    if done {
        Envelope::Post
    } else if state.claimed_by(outbox) && state.attempt_count == outbox.attempt_count {
        Envelope::Pre
    } else {
        Envelope::Conflict
    }
}

pub(super) fn canonical_targets(rooms: &[String]) -> Result<Vec<String>, StoreError> {
    let mut targets = rooms
        .iter()
        .enumerate()
        .map(|(index, room)| {
            let room = room.trim();
            if room.is_empty() {
                Err(StoreError::Invalid(format!(
                    "materialize fanout: room id at index {index} is empty"
                )))
            } else {
                Ok(room.to_owned())
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    targets.sort_unstable();
    targets.dedup();
    Ok(targets)
}

enum Next {
    Retry(Option<CommitAdjudication>),
    Done(Result<ApplyResult, ApplyError>),
}

#[derive(Clone, Copy)]
struct Round {
    prior: Option<CommitAdjudication>,
    index: usize,
    outbox_id: i64,
}

fn settle(envelope: Envelope, error: StoreError, round: Round) -> Next {
    let Round {
        prior,
        index: attempt,
        outbox_id,
    } = round;
    let commit = |adjudication| matches!(error, StoreError::Commit(_)).then_some(adjudication);
    let failed = |outcome, adjudication, error| {
        Next::Done(Err(ApplyError {
            result: ApplyResult::new(outcome, [], &[]).committed(adjudication),
            error,
        }))
    };
    match envelope {
        Envelope::Post => {
            Next::Done(Ok(ApplyResult::applied([outbox_id])
                .committed(commit(CommitAdjudication::ConfirmedPost))))
        }
        Envelope::Pre => {
            let prior = commit(CommitAdjudication::ConfirmedPre).or(prior);
            if attempt < RETRY_LIMIT {
                Next::Retry(prior)
            } else {
                failed(ApplyOutcome::Conflict, prior, error)
            }
        }
        Envelope::Missing => failed(
            ApplyOutcome::Missing,
            commit(CommitAdjudication::Missing),
            error,
        ),
        Envelope::Conflict => failed(
            ApplyOutcome::Conflict,
            commit(CommitAdjudication::Conflict),
            error,
        ),
        Envelope::Mixed => {
            let breach = StoreError::Atomicity {
                action: MATERIALIZE,
                detail: format!("canonical child set or outbox completion is partial: {error}"),
            };
            failed(
                ApplyOutcome::Indeterminate,
                commit(CommitAdjudication::Mixed),
                breach,
            )
        }
    }
}

async fn fanout_state(
    querier: &impl Querier,
    outbox_id: i64,
) -> Result<Option<FanoutState>, StoreError> {
    let Some(row) = querier.query_opt(&LOAD_OUTBOX, &[&outbox_id]).await? else {
        return Ok(None);
    };
    let children = querier
        .query(&LOAD_CHILDREN, &[&outbox_id])
        .await?
        .iter()
        .map(|child| column(child, 0))
        .collect::<Result<Vec<String>, _>>()?;
    FanoutState::decode(&row, children).map(Some)
}

fn locked_at(outbox: &Outbox) -> Result<SystemTime, StoreError> {
    outbox.locked_at.ok_or_else(|| StoreError::Conflict {
        action: MATERIALIZE,
        detail: "exact outbox lock is absent".to_owned(),
    })
}

async fn materialize_in_tx(
    querier: &impl Querier,
    outbox: &Outbox,
    targets: &[String],
) -> Result<(), StoreError> {
    let conflict = |detail: &str| StoreError::Conflict {
        action: MATERIALIZE,
        detail: detail.to_owned(),
    };
    let locked = locked_at(outbox)?;
    let state = fanout_state(querier, outbox.id)
        .await?
        .ok_or_else(|| StoreError::Missing {
            action: MATERIALIZE,
            detail: "outbox is absent".to_owned(),
        })?;
    if !state.claimed_by(outbox) {
        return Err(conflict("exact outbox lock changed"));
    }
    if !state.children.is_empty() {
        return Err(StoreError::Atomicity {
            action: MATERIALIZE,
            detail: "claimed outbox already has a child subset".to_owned(),
        });
    }
    if targets.is_empty() {
        complete_without_targets(querier, outbox, locked).await
    } else {
        insert_children(querier, outbox, targets, locked).await
    }
}

async fn complete_without_targets(
    querier: &impl Querier,
    outbox: &Outbox,
    locked: SystemTime,
) -> Result<(), StoreError> {
    let pending = OutboxStatus::Pending.label();
    let completed = querier
        .execute(
            &COMPLETE_NO_TARGETS,
            &[&OutboxStatus::Sent.label(), &outbox.id, &pending, &locked],
        )
        .await?;
    if completed == 1 {
        Ok(())
    } else {
        Err(StoreError::Conflict {
            action: MATERIALIZE,
            detail: "no-target completion lost exact lock".to_owned(),
        })
    }
}

async fn insert_children(
    querier: &impl Querier,
    outbox: &Outbox,
    targets: &[String],
    locked: SystemTime,
) -> Result<(), StoreError> {
    let pending = OutboxStatus::Pending.label();
    querier
        .execute(&INSERT_CHILDREN, &[&outbox.id, &pending, &targets])
        .await?;
    let inserted = fanout_state(querier, outbox.id)
        .await?
        .map(|state| state.children);
    if inserted.as_deref() != Some(targets) {
        return Err(StoreError::Atomicity {
            action: MATERIALIZE,
            detail: "inserted child set does not match target snapshot".to_owned(),
        });
    }
    let released = querier
        .execute(&RELEASE, &[&outbox.id, &pending, &locked])
        .await?;
    if released == 1 {
        Ok(())
    } else {
        Err(StoreError::Conflict {
            action: MATERIALIZE,
            detail: "outbox release lost exact lock".to_owned(),
        })
    }
}

async fn fail_in_tx(
    querier: &impl Querier,
    outbox: &Outbox,
    next: &Failing,
) -> Result<(), StoreError> {
    let locked = locked_at(outbox)?;
    let ids: Vec<i64> = querier
        .query(
            &FAIL,
            &[
                &next.status.label(),
                &next.attempt_count,
                &millis(next.delay),
                &next.terminal,
                &next.reason,
                &outbox.id,
                &OutboxStatus::Pending.label(),
                &outbox.attempt_count,
                &locked,
            ],
        )
        .await?
        .iter()
        .map(|row| column(row, 0))
        .collect::<Result<_, _>>()?;
    if ids == [outbox.id] {
        Ok(())
    } else {
        Err(StoreError::Conflict {
            action: FAIL_ACTION,
            detail: "exact outbox fence changed".to_owned(),
        })
    }
}

fn limit_param(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

impl Store {
    pub async fn claim_fanout(&self, batch: usize) -> Result<Vec<Outbox>, StoreError> {
        if batch == 0 {
            return Err(StoreError::Invalid(
                "claim outboxes for fanout: batch size must be positive".to_owned(),
            ));
        }
        self.lease()
            .await?
            .query(
                &CLAIM,
                &[
                    &OutboxStatus::Pending.label(),
                    &millis(self.config.lock_timeout),
                    &millis(self.config.claim_freshness),
                    &limit_param(batch),
                ],
            )
            .await?
            .iter()
            .map(Outbox::decode)
            .collect()
    }

    pub async fn subscriber_rooms(
        &self,
        channel_id: &str,
        kind: OutboxKind,
        audience: Audience<'_>,
    ) -> Result<Vec<String>, StoreError> {
        let channel_id = channel_id.trim();
        let rows = self
            .lease()
            .await?
            .query(&SUBSCRIBERS, &[&channel_id, &kind.alarm_kind().label()])
            .await?;
        let mut seen = HashSet::new();
        let mut rooms = Vec::new();
        for row in &rows {
            let room: String = column(row, 0)?;
            let host: String = column(row, 1)?;
            let room = room.trim();
            if audience.admits(&host) && !room.is_empty() && seen.insert(room.to_owned()) {
                rooms.push(room.to_owned());
            }
        }
        Ok(rooms)
    }

    pub async fn paused_rooms(&self, room_ids: &[String]) -> Result<HashSet<String>, StoreError> {
        if room_ids.is_empty() {
            return Ok(HashSet::new());
        }
        self.lease()
            .await?
            .query(&PAUSED, &[&room_ids])
            .await?
            .iter()
            .map(|row| column(row, 0))
            .collect()
    }

    async fn materialize_once(
        &self,
        outbox: &Outbox,
        targets: &[String],
    ) -> Result<(), StoreError> {
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        materialize_in_tx(&tx, outbox, targets).await?;
        tx.commit().await.map_err(StoreError::Commit)
    }

    async fn fail_once(&self, outbox: &Outbox, next: &Failing) -> Result<(), StoreError> {
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        fail_in_tx(&tx, outbox, next).await?;
        tx.commit().await.map_err(StoreError::Commit)
    }

    async fn reread(
        &self,
        outbox_id: i64,
        error: StoreError,
    ) -> Result<(Option<FanoutState>, StoreError), ApplyError> {
        let state = match self.lease().await {
            Ok(lease) => fanout_state(&lease, outbox_id).await,
            Err(failure) => Err(failure),
        };
        if let Ok(state) = state {
            return Ok((state, error));
        }
        let commit =
            matches!(error, StoreError::Commit(_)).then_some(CommitAdjudication::Indeterminate);
        Err(ApplyError {
            result: ApplyResult::new(ApplyOutcome::Indeterminate, [], &[]).committed(commit),
            error,
        })
    }

    async fn applied_targets(
        &self,
        outbox: &Outbox,
        targets: &[String],
    ) -> Result<ApplyResult, ApplyError> {
        let mut prior = None;
        for attempt in 0..=RETRY_LIMIT {
            let error = match self.materialize_once(outbox, targets).await {
                Ok(()) => return Ok(ApplyResult::applied([outbox.id]).committed(prior)),
                Err(error) => error,
            };
            let (state, error) = self.reread(outbox.id, error).await?;
            let envelope = materialize_envelope(state.as_ref(), outbox, targets);
            match settle(
                envelope,
                error,
                Round {
                    prior,
                    index: attempt,
                    outbox_id: outbox.id,
                },
            ) {
                Next::Retry(next) => prior = next,
                Next::Done(done) => return done,
            }
        }
        Err(exhausted(MATERIALIZE))
    }

    pub async fn materialize_fanout(
        &self,
        outbox: &Outbox,
        targets: &FanoutTargets,
    ) -> Result<FanoutReport, ApplyError> {
        let conflict = |error| ApplyError::of(ApplyOutcome::Conflict, error);
        if outbox.id <= 0 {
            return Err(conflict(StoreError::Invalid(
                "materialize fanout: exact outbox lock is absent".to_owned(),
            )));
        }
        locked_at(outbox).map_err(conflict)?;
        let canonical = canonical_targets(&targets.rooms).map_err(conflict)?;
        let hidden: HashSet<String> = targets
            .suppressed
            .iter()
            .map(|room| room.trim().to_owned())
            .collect();
        let total = canonical.len();
        let unsuppressed: Vec<String> = canonical
            .into_iter()
            .filter(|room| !hidden.contains(room))
            .collect();
        let suppressed = total - unsuppressed.len();
        let paused = self
            .paused_rooms(&unsuppressed)
            .await
            .map_err(|error| ApplyError::of(ApplyOutcome::Indeterminate, error))?;
        let rooms: Vec<String> = unsuppressed
            .iter()
            .filter(|room| !paused.contains(*room))
            .cloned()
            .collect();
        let result = self.applied_targets(outbox, &rooms).await?;
        Ok(FanoutReport {
            result,
            delivery_count: rooms.len(),
            no_targets: rooms.is_empty(),
            paused: unsuppressed.len() - rooms.len(),
            suppressed,
        })
    }

    pub async fn apply_fanout_failure(
        &self,
        outbox: &Outbox,
        reason: &str,
    ) -> Result<ApplyResult, ApplyError> {
        if outbox.id <= 0 || outbox.locked_at.is_none() || outbox.attempt_count < 0 {
            return Err(ApplyError::of(
                ApplyOutcome::Conflict,
                StoreError::Invalid(
                    "apply fanout failure: exact outbox fence is invalid".to_owned(),
                ),
            ));
        }
        let next = Failing::after(&self.config, outbox, reason);
        let mut prior = None;
        for index in 0..=RETRY_LIMIT {
            let error = match self.fail_once(outbox, &next).await {
                Ok(()) => return Ok(ApplyResult::applied([outbox.id]).committed(prior)),
                Err(error) => error,
            };
            if matches!(error, StoreError::Conflict { .. }) {
                return Err(ApplyError::of(ApplyOutcome::Conflict, error));
            }
            let (state, error) = self.reread(outbox.id, error).await?;
            let envelope = failure_envelope(state.as_ref(), outbox, &next);
            match settle(
                envelope,
                error,
                Round {
                    prior,
                    index,
                    outbox_id: outbox.id,
                },
            ) {
                Next::Retry(next_prior) => prior = next_prior,
                Next::Done(done) => return done,
            }
        }
        Err(exhausted(FAIL_ACTION))
    }

    pub async fn revive_failed_fanout(
        &self,
        freshness: Duration,
        limit: usize,
    ) -> Result<Vec<i64>, StoreError> {
        if freshness.is_zero() || limit == 0 {
            return Err(StoreError::Invalid(
                "revive failed fanout outboxes: invalid bounds".to_owned(),
            ));
        }
        self.lease()
            .await?
            .query(
                &REVIVE,
                &[
                    &OutboxStatus::Failed.label(),
                    &millis(freshness),
                    &millis(self.config.lock_timeout),
                    &limit_param(limit),
                    &OutboxStatus::Pending.label(),
                ],
            )
            .await?
            .iter()
            .map(|row| column(row, 0))
            .collect()
    }

    pub async fn cleanup_expired_fanout(
        &self,
        max_age: Duration,
        limit: usize,
    ) -> Result<Vec<i64>, StoreError> {
        if max_age.is_zero() || limit == 0 {
            return Err(StoreError::Invalid(
                "cleanup expired fanout outboxes: invalid bounds".to_owned(),
            ));
        }
        self.lease()
            .await?
            .query(
                &CLEANUP,
                &[
                    &OutboxStatus::Pending.label(),
                    &millis(max_age),
                    &millis(self.config.lock_timeout),
                    &limit_param(limit),
                ],
            )
            .await?
            .iter()
            .map(|row| column(row, 0))
            .collect()
    }
}

fn exhausted(action: &str) -> ApplyError {
    ApplyError::of(
        ApplyOutcome::Indeterminate,
        StoreError::Invalid(format!("{action}: retry loop exhausted")),
    )
}
