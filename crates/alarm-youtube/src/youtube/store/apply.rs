use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};

use hololive_db::postgres::{self, Querier, Row, Statement};
use thiserror::Error;

use super::{Delivery, Store, StoreError, column, millis, sorted_unique, truncated};
use crate::youtube::fence::{self, Observation};
use crate::youtube::lifecycle::{Due, Rule};

const APPLY_ROWS: Statement =
    Statement::asset(include_str!("../queries/transition_apply_rows.sql"));
const WAIT_WRITER: Statement =
    Statement::asset(include_str!("../queries/transition_wait_writer.sql"));
const READ_ROWS: Statement = Statement::asset(include_str!("../queries/transition_read_rows.sql"));
pub(super) const RETRY_LIMIT: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied,
    Conflict,
    Missing,
    Indeterminate,
}

impl ApplyOutcome {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Conflict => "conflict",
            Self::Missing => "missing",
            Self::Indeterminate => "indeterminate",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitAdjudication {
    ConfirmedPost,
    ConfirmedPre,
    Missing,
    Conflict,
    Mixed,
    Indeterminate,
}

impl CommitAdjudication {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ConfirmedPost => "confirmed_post",
            Self::ConfirmedPre => "confirmed_pre",
            Self::Missing => "missing",
            Self::Conflict => "conflict",
            Self::Mixed => "mixed",
            Self::Indeterminate => "indeterminate",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyResult {
    pub outcome: ApplyOutcome,
    pub touched_outbox_ids: Vec<i64>,
    pub rules: Vec<Rule>,
    pub commit: Option<CommitAdjudication>,
}

impl ApplyResult {
    pub(super) fn new(
        outcome: ApplyOutcome,
        outbox_ids: impl IntoIterator<Item = i64>,
        rules: &[Rule],
    ) -> Self {
        Self {
            outcome,
            touched_outbox_ids: sorted_unique(outbox_ids),
            rules: rules.to_vec(),
            commit: None,
        }
    }

    pub(super) fn applied(outbox_ids: impl IntoIterator<Item = i64>) -> Self {
        Self::new(ApplyOutcome::Applied, outbox_ids, &[])
    }

    #[must_use]
    pub(super) const fn committed(mut self, commit: Option<CommitAdjudication>) -> Self {
        self.commit = commit;
        self
    }
}

#[derive(Debug, Error)]
#[error("{error} ({})", self.result.outcome.label())]
pub struct ApplyError {
    pub result: ApplyResult,
    #[source]
    pub error: StoreError,
}

impl ApplyError {
    pub(super) fn of(outcome: ApplyOutcome, error: StoreError) -> Self {
        Self {
            result: ApplyResult::new(outcome, [], &[]),
            error,
        }
    }

    pub(super) fn unconfirmed(error: StoreError) -> Self {
        let commit = if matches!(error, StoreError::Atomicity { .. }) {
            CommitAdjudication::Mixed
        } else {
            CommitAdjudication::Indeterminate
        };
        Self {
            result: ApplyResult::new(ApplyOutcome::Indeterminate, [], &[]).committed(Some(commit)),
            error,
        }
    }

    pub(super) fn classify(error: StoreError, rules: &[Rule]) -> Self {
        let outcome = match &error {
            StoreError::Fence(miss) if miss.only_missing() => ApplyOutcome::Missing,
            StoreError::Fence(_) | StoreError::Conflict { .. } | StoreError::Decision(_) => {
                ApplyOutcome::Conflict
            }
            _ => ApplyOutcome::Indeterminate,
        };
        Self {
            result: ApplyResult::new(outcome, [], rules),
            error,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Transition {
    pub before: Delivery,
    pub after: Delivery,
    pub due: Due,
    pub lock_from_clock: bool,
    pub sent_from_clock: bool,
}

impl Transition {
    pub fn new(before: Delivery, change: impl FnOnce(&mut Delivery)) -> Self {
        let mut after = before.clone();
        after.row_version += 1;
        change(&mut after);
        Self {
            before,
            after,
            due: Due::Keep,
            lock_from_clock: false,
            sent_from_clock: false,
        }
    }

    #[must_use]
    pub const fn due(mut self, due: Due) -> Self {
        self.due = due;
        self
    }

    #[must_use]
    pub const fn lock_from_clock(mut self) -> Self {
        self.lock_from_clock = true;
        self
    }

    #[must_use]
    pub const fn sent_from_clock(mut self) -> Self {
        self.sent_from_clock = true;
        self
    }

    pub fn deferred(before: Delivery, due: Due) -> Self {
        Self::new(before, |after| {
            after.status = crate::youtube::DeliveryStatus::Pending;
            after.locked_at = None;
            after.locked_by = None;
            after.error.clear();
            after.sent_at = None;
        })
        .due(due)
    }

    pub fn terminal(before: Delivery, status: crate::youtube::DeliveryStatus, error: &str) -> Self {
        Self::new(before, |after| {
            after.status = status;
            after.locked_at = None;
            after.locked_by = None;
            after.sent_at = None;
            error.clone_into(&mut after.error);
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Transitioned {
    pub outbox_ids: Vec<i64>,
    pub at: Option<SystemTime>,
}

#[derive(Default)]
struct Vectors<'a> {
    ids: Vec<i64>,
    expected_statuses: Vec<&'static str>,
    expected_versions: Vec<i64>,
    expected_owners: Vec<Option<&'a str>>,
    next_statuses: Vec<&'static str>,
    next_versions: Vec<i64>,
    next_attempts: Vec<i32>,
    due_delays: Vec<Option<i64>>,
    due_floors: Vec<Option<SystemTime>>,
    locks_from_clock: Vec<bool>,
    next_owners: Vec<Option<&'a str>>,
    sents_from_clock: Vec<bool>,
    next_sent_ats: Vec<Option<SystemTime>>,
    next_errors: Vec<String>,
}

impl<'a> Vectors<'a> {
    fn push(&mut self, transition: &'a Transition) {
        let (before, after) = (&transition.before, &transition.after);
        let (delay, floor) = match transition.due {
            Due::Keep => (None, None),
            Due::Delay { delay, floor } => (Some(millis(delay)), floor),
        };
        self.ids.push(before.id);
        self.expected_statuses.push(before.status.label());
        self.expected_versions.push(before.row_version);
        self.expected_owners.push(before.locked_by.as_deref());
        self.next_statuses.push(after.status.label());
        self.next_versions.push(after.row_version);
        self.next_attempts.push(after.attempt_count);
        self.due_delays.push(delay);
        self.due_floors.push(floor);
        self.locks_from_clock.push(transition.lock_from_clock);
        self.next_owners.push(after.locked_by.as_deref());
        self.sents_from_clock.push(transition.sent_from_clock);
        self.next_sent_ats.push(after.sent_at);
        self.next_errors.push(truncated(&after.error));
    }
}

fn observation(row: &Row) -> Result<Observation, StoreError> {
    Ok(Observation {
        id: column(row, 0)?,
        status: column::<Option<String>>(row, 1)?.unwrap_or_default(),
        status_matches: column(row, 2)?,
        owner_matches: column(row, 3)?,
        version_matches: column(row, 4)?,
        lease_valid: column(row, 5)?,
        membership_matches: column(row, 6)?,
        members_non_terminal: column(row, 7)?,
        request_matches: column(row, 8)?,
        applied: column(row, 9)?,
    })
}

pub(super) fn observations(rows: &[Row]) -> Result<Vec<Observation>, StoreError> {
    rows.iter().map(observation).collect()
}

pub(super) async fn apply_rows(
    querier: &impl Querier,
    action: &'static str,
    transitions: &[Transition],
    lease: Option<Duration>,
) -> Result<Transitioned, StoreError> {
    if transitions.is_empty() {
        return Ok(Transitioned {
            outbox_ids: Vec::new(),
            at: None,
        });
    }
    let mut v = Vectors::default();
    for transition in transitions {
        v.push(transition);
    }
    let lease = lease.map(millis);
    let rows = querier
        .query(
            &APPLY_ROWS,
            &[
                &v.ids,
                &v.expected_statuses,
                &v.expected_versions,
                &v.expected_owners,
                &v.next_statuses,
                &v.next_versions,
                &v.next_attempts,
                &v.due_delays,
                &v.due_floors,
                &v.locks_from_clock,
                &v.next_owners,
                &v.sents_from_clock,
                &v.next_sent_ats,
                &v.next_errors,
                &lease,
            ],
        )
        .await?;
    fence::check(action, &v.ids, &observations(&rows)?)?;
    let at = rows.first().map(|row| column(row, 10)).transpose()?;
    Ok(Transitioned {
        outbox_ids: sorted_unique(
            transitions
                .iter()
                .map(|transition| transition.after.outbox_id),
        ),
        at,
    })
}

pub(super) async fn readback_until<T>(
    deadline: Instant,
    read: impl Future<Output = Result<T, StoreError>>,
) -> Result<T, StoreError> {
    let deadline = tokio::time::Instant::from_std(deadline);
    let result = tokio::time::timeout_at(deadline, read)
        .await
        .map_err(|_| postgres::Error::DeadlineExceeded)?;
    if tokio::time::Instant::now() >= deadline
        && matches!(result, Ok(_) | Err(StoreError::Atomicity { .. }))
    {
        return Err(postgres::Error::DeadlineExceeded.into());
    }
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Envelope {
    Pre,
    Post,
    Conflict,
    Missing,
    Mixed,
}

fn same_state(actual: &Delivery, expected: &Delivery) -> bool {
    actual.id == expected.id
        && actual.outbox_id == expected.outbox_id
        && actual.status == expected.status
        && actual.attempt_count == expected.attempt_count
        && actual.row_version == expected.row_version
        && actual.locked_by == expected.locked_by
        && actual.error == expected.error
}

pub(super) fn classify(transitions: &[Transition], actual: &[Delivery]) -> Envelope {
    let by_id: HashMap<i64, &Delivery> = actual.iter().map(|row| (row.id, row)).collect();
    let (mut pre, mut post) = (0, 0);
    for transition in transitions {
        let Some(row) = by_id.get(&transition.before.id) else {
            return Envelope::Missing;
        };
        if same_state(row, &transition.after) {
            post += 1;
        } else if same_state(row, &transition.before) {
            pre += 1;
        }
    }
    if post == transitions.len() {
        Envelope::Post
    } else if pre == transitions.len() {
        Envelope::Pre
    } else if pre > 0 || post > 0 {
        Envelope::Mixed
    } else {
        Envelope::Conflict
    }
}

pub(super) enum Verdict {
    Retry(Option<CommitAdjudication>),
    Applied(ApplyResult),
    Failed(ApplyError),
}

pub(super) struct Plan {
    pub action: &'static str,
    pub mixed: &'static str,
}

pub(super) struct Attempted<T> {
    pub value: Option<T>,
    pub transitions: Vec<Transition>,
    pub rules: Vec<Rule>,
    pub outcome: Result<Vec<i64>, StoreError>,
}

pub(super) struct Driven<T> {
    pub value: Option<T>,
    pub result: ApplyResult,
    pub adjudicated: bool,
}

struct Attempt<'a> {
    action: &'static str,
    mixed: &'static str,
    rules: &'a [Rule],
    prior: Option<CommitAdjudication>,
    index: usize,
    deadline: Option<Instant>,
}

impl Attempt<'_> {
    fn failed(
        &self,
        outcome: ApplyOutcome,
        commit: Option<CommitAdjudication>,
        error: StoreError,
    ) -> Verdict {
        Verdict::Failed(ApplyError {
            result: ApplyResult::new(outcome, [], self.rules).committed(commit),
            error,
        })
    }

    fn verdict(
        &self,
        envelope: Envelope,
        transitions: &[Transition],
        error: StoreError,
    ) -> Verdict {
        let commit = |adjudication| matches!(error, StoreError::Commit(_)).then_some(adjudication);
        match envelope {
            Envelope::Post => Verdict::Applied(
                ApplyResult::new(
                    ApplyOutcome::Applied,
                    transitions.iter().map(|t| t.after.outbox_id),
                    self.rules,
                )
                .committed(commit(CommitAdjudication::ConfirmedPost)),
            ),
            Envelope::Pre => {
                let prior = commit(CommitAdjudication::ConfirmedPre).or(self.prior);
                if self.index < RETRY_LIMIT {
                    Verdict::Retry(prior)
                } else {
                    self.failed(ApplyOutcome::Conflict, prior, error)
                }
            }
            Envelope::Missing => self.failed(
                ApplyOutcome::Missing,
                commit(CommitAdjudication::Missing),
                error,
            ),
            Envelope::Conflict => self.failed(
                ApplyOutcome::Conflict,
                commit(CommitAdjudication::Conflict),
                error,
            ),
            Envelope::Mixed => {
                let commit = commit(CommitAdjudication::Mixed);
                let breach = StoreError::Atomicity {
                    action: self.action,
                    detail: format!("{}: {error}", self.mixed),
                };
                self.failed(ApplyOutcome::Indeterminate, commit, breach)
            }
        }
    }
}

impl Store {
    async fn envelope(
        &self,
        transitions: &[Transition],
        deadline: Option<Instant>,
        commit_unknown: bool,
    ) -> Result<Envelope, StoreError> {
        let lease = match deadline {
            Some(deadline) => self.settlement_lease_until(deadline).await?,
            None => self.lease().await?,
        };
        if commit_unknown
            && lease
                .query_opt(&WAIT_WRITER, &[&transitions[0].before.id])
                .await?
                .is_none()
        {
            return Ok(Envelope::Missing);
        }
        let ids: Vec<i64> = transitions.iter().map(|t| t.before.id).collect();
        let rows = lease.query(&READ_ROWS, &[&ids]).await?;
        if rows.len() != transitions.len() {
            return Ok(Envelope::Missing);
        }
        let actual = rows
            .iter()
            .map(Delivery::decode)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(classify(transitions, &actual))
    }

    async fn adjudicate(
        &self,
        attempt: &Attempt<'_>,
        transitions: &[Transition],
        error: StoreError,
    ) -> Verdict {
        if matches!(
            error,
            StoreError::Conflict { .. } | StoreError::Fence(_) | StoreError::Decision(_)
        ) {
            return Verdict::Failed(ApplyError::classify(error, attempt.rules));
        }
        if transitions.is_empty() {
            return attempt.failed(ApplyOutcome::Indeterminate, None, error);
        }
        let commit_unknown = matches!(error, StoreError::Commit(_));
        let read = self.envelope(transitions, attempt.deadline, commit_unknown);
        let envelope = match attempt.deadline {
            Some(deadline) => readback_until(deadline, read).await,
            None => read.await,
        };
        if let Ok(envelope) = envelope {
            return attempt.verdict(envelope, transitions, error);
        }
        let commit = commit_unknown.then_some(CommitAdjudication::Indeterminate);
        attempt.failed(ApplyOutcome::Indeterminate, commit, error)
    }
}

impl Store {
    pub(super) async fn drive<T, F: Future<Output = Attempted<T>> + Send>(
        &self,
        plan: &Plan,
        deadline: Option<Instant>,
        mut run: impl FnMut() -> F,
    ) -> Result<Driven<T>, ApplyError> {
        let mut prior = None;
        for index in 0..=RETRY_LIMIT {
            let attempted = run().await;
            let error = match attempted.outcome {
                Ok(touched) => {
                    return Ok(Driven {
                        value: attempted.value,
                        result: ApplyResult::new(ApplyOutcome::Applied, touched, &attempted.rules)
                            .committed(prior),
                        adjudicated: false,
                    });
                }
                Err(error) => error,
            };
            let attempt = Attempt {
                action: plan.action,
                mixed: plan.mixed,
                rules: &attempted.rules,
                prior,
                index,
                deadline,
            };
            match self
                .adjudicate(&attempt, &attempted.transitions, error)
                .await
            {
                Verdict::Retry(next) => prior = next,
                Verdict::Applied(result) => {
                    return Ok(Driven {
                        value: attempted.value,
                        result,
                        adjudicated: true,
                    });
                }
                Verdict::Failed(failure) => return Err(failure),
            }
        }
        Err(ApplyError::of(
            ApplyOutcome::Indeterminate,
            StoreError::Invalid(format!("{}: retry budget exhausted", plan.action)),
        ))
    }
}
