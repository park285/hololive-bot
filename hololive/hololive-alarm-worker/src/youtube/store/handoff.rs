use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use hololive_shared::postgres::{Querier, Row, Statement};

use super::{ApplyError, ApplyOutcome, ApplyResult, Store, StoreError, column, millis};
use crate::youtube::fence::{self, FenceMiss, Observation};

mod settle;

pub use settle::{HandoffFailure, HandoffReason};

const CLAIM_DUE: Statement = Statement::asset(include_str!("../queries/handoff_claim_due.sql"));
const FENCE_FRAGMENT: &str = "/* fragment:handoff_request_fence */";
const FENCE: &str = include_str!("../queries/handoff_request_fence.sql");

static COMPLETE: std::sync::LazyLock<Statement> = std::sync::LazyLock::new(|| {
    super::compose(
        include_str!("../queries/handoff_complete.sql"),
        FENCE_FRAGMENT,
        FENCE,
    )
});
static RESCHEDULE: std::sync::LazyLock<Statement> = std::sync::LazyLock::new(|| {
    super::compose(
        include_str!("../queries/handoff_reschedule.sql"),
        FENCE_FRAGMENT,
        FENCE,
    )
});
static REQUEST_LOCK: std::sync::LazyLock<Statement> = std::sync::LazyLock::new(|| {
    super::compose(
        include_str!("../queries/handoff_request_lock.sql"),
        FENCE_FRAGMENT,
        FENCE,
    )
});

const COMPLETE_ACTION: &str = "handoff_complete";
const RESCHEDULE_ACTION: &str = "handoff_reschedule";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffClaim {
    pub base_id: String,
    pub iris_request_id: String,
    pub generation: i32,
    pub message_hash: String,
    pub member_ids: Vec<i64>,
    pub sent_members: BTreeMap<i64, i64>,
    pub check_token: SystemTime,
    pub elapsed: Option<Duration>,
    pub attempt_count: i32,
    claim_xid: String,
}

impl HandoffClaim {
    #[cfg(test)]
    pub(in crate::youtube::store) fn with_claim_xid(mut self, claim_xid: &str) -> Self {
        claim_xid.clone_into(&mut self.claim_xid);
        self
    }

    fn decode(row: &Row) -> Result<Self, StoreError> {
        let sent_ids: Vec<i64> = column(row, 9)?;
        let versions: Vec<i64> = column(row, 10)?;
        if sent_ids.len() != versions.len() {
            return Err(StoreError::Invalid(format!(
                "scan youtube handoff claim: {} sent members with {} versions",
                sent_ids.len(),
                versions.len()
            )));
        }
        let elapsed: Option<i64> = column(row, 7)?;
        Ok(Self {
            base_id: column(row, 0)?,
            iris_request_id: column::<Option<String>>(row, 1)?.unwrap_or_default(),
            generation: column(row, 2)?,
            message_hash: column(row, 3)?,
            member_ids: column(row, 4)?,
            check_token: column(row, 5)?,
            claim_xid: column(row, 6)?,
            elapsed: elapsed.map(|ms| Duration::from_millis(u64::try_from(ms).unwrap_or_default())),
            attempt_count: column(row, 8)?,
            sent_members: sent_ids.into_iter().zip(versions).collect(),
        })
    }

    fn validate(&self) -> Result<(), StoreError> {
        let invalid = if self.base_id.is_empty() || self.iris_request_id.is_empty() {
            "handoff claim has no admitted request"
        } else if self.member_ids.is_empty() {
            "handoff claim has no frozen members"
        } else {
            return Ok(());
        };
        Err(StoreError::Invalid(invalid.to_owned()))
    }

    async fn fence(
        &self,
        querier: &impl Querier,
        statement: &Statement,
        extra: Option<&Reschedule>,
    ) -> Result<RequestFence, StoreError> {
        let base = [
            &self.base_id as &(dyn hololive_shared::postgres::ToSql + Sync),
            &self.check_token,
            &self.iris_request_id,
            &self.generation,
            &self.message_hash,
            &self.member_ids,
            &self.claim_xid,
        ];
        let rows = match extra {
            None => querier.query(statement, &base).await?,
            Some(more) => {
                let mut params = base.to_vec();
                params.extend([
                    &more.ids as &(dyn hololive_shared::postgres::ToSql + Sync),
                    &more.versions,
                    &more.step,
                    &more.horizon,
                ]);
                querier.query(statement, &params).await?
            }
        };
        RequestFence::from_rows(&rows)
    }

    fn observations(&self, fence: RequestFence) -> Vec<Observation> {
        if !fence.present {
            return Vec::new();
        }
        self.member_ids
            .iter()
            .map(|&id| Observation {
                id,
                status: String::new(),
                status_matches: true,
                owner_matches: true,
                version_matches: fence.token_matches,
                lease_valid: true,
                membership_matches: true,
                members_non_terminal: fence.members_match,
                request_matches: fence.request_matches,
                applied: false,
            })
            .collect()
    }

    fn claim_miss(&self, action: &'static str, fence: RequestFence) -> Result<(), FenceMiss> {
        if fence.present && fence.token_matches && fence.request_matches {
            return Ok(());
        }
        let held = RequestFence {
            members_match: true,
            ..fence
        };
        fence::check(action, &self.member_ids, &self.observations(held))
    }
}

#[derive(Clone, Copy)]
struct RequestUpdate<'a> {
    action: &'static str,
    statement: &'a Statement,
}

struct Reschedule {
    ids: Vec<i64>,
    versions: Vec<i64>,
    step: i64,
    horizon: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the request fence query returns four independent predicates"
)]
struct RequestFence {
    present: bool,
    token_matches: bool,
    request_matches: bool,
    members_match: bool,
    applied: bool,
}

impl RequestFence {
    fn from_rows(rows: &[Row]) -> Result<Self, StoreError> {
        match rows {
            [] => Ok(Self::default()),
            [row] => Ok(Self {
                present: true,
                token_matches: column(row, 0)?,
                request_matches: column(row, 1)?,
                members_match: column(row, 2)?,
                applied: column(row, 3)?,
            }),
            _ => Err(StoreError::Invalid(format!(
                "scan handoff fence: {} request rows",
                rows.len()
            ))),
        }
    }
}

pub(super) fn miss_outcome(error: &StoreError) -> ApplyOutcome {
    match error {
        StoreError::Fence(miss) if miss.only_missing() => ApplyOutcome::Missing,
        StoreError::Fence(_) => ApplyOutcome::Conflict,
        _ => ApplyOutcome::Indeterminate,
    }
}

fn at_least_millisecond(span: Duration) -> bool {
    span >= Duration::from_millis(1)
}

impl Store {
    pub async fn claim_handoff_due(
        &self,
        limit: usize,
        soft_claim: Duration,
    ) -> Result<Vec<HandoffClaim>, StoreError> {
        if limit == 0 || !at_least_millisecond(soft_claim) {
            return Err(StoreError::Invalid(
                "claim youtube handoff checks: limit and soft claim must be positive".to_owned(),
            ));
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.lease()
            .await?
            .query(&CLAIM_DUE, &[&limit, &millis(soft_claim)])
            .await?
            .iter()
            .map(HandoffClaim::decode)
            .collect()
    }

    async fn apply_request(
        &self,
        update: RequestUpdate<'_>,
        claim: &HandoffClaim,
        extra: Option<&Reschedule>,
    ) -> Result<ApplyResult, ApplyError> {
        let RequestUpdate { action, statement } = update;
        let fail = |outcome, error| Err(ApplyError::of(outcome, error));
        if let Err(error) = claim.validate() {
            return fail(ApplyOutcome::Conflict, error);
        }
        let lease = match self.lease().await {
            Ok(lease) => lease,
            Err(error) => return fail(ApplyOutcome::Indeterminate, error),
        };
        let fence = match claim.fence(&lease, statement, extra).await {
            Ok(fence) => fence,
            Err(error) => return fail(ApplyOutcome::Indeterminate, error),
        };
        if let Err(miss) = claim.claim_miss(action, fence) {
            let error = StoreError::Fence(miss);
            return fail(miss_outcome(&error), error);
        }
        if !fence.members_match {
            let closed = fence::check(action, &claim.member_ids, &claim.observations(fence))
                .err()
                .map_or_else(
                    || StoreError::Invalid(format!("{action}: members changed")),
                    StoreError::HandoffClosed,
                );
            return fail(ApplyOutcome::Conflict, closed);
        }
        if !fence.applied {
            return fail(
                ApplyOutcome::Indeterminate,
                StoreError::Invalid(format!("{action}: fenced request was not updated")),
            );
        }
        Ok(ApplyResult::applied([]))
    }

    pub async fn complete_handoff(&self, claim: &HandoffClaim) -> Result<ApplyResult, ApplyError> {
        self.apply_request(
            RequestUpdate {
                action: COMPLETE_ACTION,
                statement: &COMPLETE,
            },
            claim,
            None,
        )
        .await
    }

    pub async fn reschedule_handoff(
        &self,
        claim: &HandoffClaim,
        step: Duration,
        horizon: Duration,
    ) -> Result<ApplyResult, ApplyError> {
        if !at_least_millisecond(step) || !at_least_millisecond(horizon) {
            return Err(ApplyError::of(
                ApplyOutcome::Conflict,
                StoreError::Invalid(format!(
                    "{RESCHEDULE_ACTION}: step and horizon must be at least 1ms"
                )),
            ));
        }
        let extra = Reschedule {
            ids: claim.sent_members.keys().copied().collect(),
            versions: claim.sent_members.values().copied().collect(),
            step: millis(step),
            horizon: millis(horizon),
        };
        self.apply_request(
            RequestUpdate {
                action: RESCHEDULE_ACTION,
                statement: &RESCHEDULE,
            },
            claim,
            Some(&extra),
        )
        .await
    }
}
