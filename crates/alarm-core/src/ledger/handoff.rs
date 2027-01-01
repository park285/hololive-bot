use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Row, Statement, Template, ToSql};

use super::fence::{self, Checks, Observation, Step};
use super::miss::Action;
use super::{
    connection::Store,
    error::{Error, Invalid},
    model::{MAX_GENERATION, releasable},
    redact::StoredError,
    rows::{column, millis, retry_millis, status},
};
use crate::ledger::request::reissued_client_request_id;

const FENCE: &str = "/* fragment:handoff_fence */";
const CLAIM_DUE: Statement = Statement::asset(include_str!("queries/handoff_claim_due.sql"));

static COMPLETE: LazyLock<Statement> =
    LazyLock::new(|| fenced(include_str!("queries/handoff_complete.sql")));
static RESCHEDULE: LazyLock<Statement> =
    LazyLock::new(|| fenced(include_str!("queries/handoff_reschedule.sql")));
static REISSUE: LazyLock<Statement> =
    LazyLock::new(|| fenced(include_str!("queries/handoff_reissue.sql")));
static DLQ: LazyLock<Statement> = LazyLock::new(|| fenced(include_str!("queries/handoff_dlq.sql")));
static QUARANTINE: LazyLock<Statement> =
    LazyLock::new(|| fenced(include_str!("queries/handoff_quarantine.sql")));
static ROOM_NOT_JOINED: LazyLock<Statement> =
    LazyLock::new(|| fenced(include_str!("queries/handoff_room_not_joined.sql")));

fn fenced(sql: &'static str) -> Statement {
    Template::asset(sql).fill(
        FENCE,
        &Template::asset(include_str!("queries/handoff_fence.sql")),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffClaim {
    pub unit_id: i64,
    pub iris_request_id: String,
    pub client_request_id: String,
    pub base_client_request_id: String,
    pub generation: i32,
    pub delivery_ids: Vec<i64>,
    pub check_token: SystemTime,
    pub elapsed: Option<Duration>,
    pub attempt_count: i32,
    pub claim_keys: Vec<String>,
    pub(crate) claim_xid: String,
}

impl HandoffClaim {
    fn read(row: &Row) -> Result<Self, Error> {
        let base: Option<String> = column(row, 3)?;
        let ids: Option<Vec<i64>> = column(row, 5)?;
        let elapsed: Option<i64> = column(row, 8)?;
        let elapsed = elapsed
            .map(|ms| {
                u64::try_from(ms)
                    .map(Duration::from_millis)
                    .map_err(|_| Error::Inconsistent(format!("negative handoff elapsed {ms}ms")))
            })
            .transpose()?;
        Ok(Self {
            unit_id: column(row, 0)?,
            iris_request_id: column(row, 1)?,
            client_request_id: column(row, 2)?,
            base_client_request_id: base.unwrap_or_default(),
            generation: column(row, 4)?,
            delivery_ids: ids.unwrap_or_default(),
            check_token: column(row, 6)?,
            claim_xid: column(row, 7)?,
            elapsed,
            attempt_count: column(row, 9)?,
            claim_keys: column(row, 10)?,
        })
    }
}

struct Settled {
    member: Option<Observation>,
    held: bool,
}

fn settled(row: &Row) -> Result<Settled, Error> {
    let held: bool = column(row, 10)?;
    let id: Option<i64> = column(row, 0)?;
    let Some(id) = id else {
        return Ok(Settled { member: None, held });
    };
    let flag = |index| {
        column::<Option<bool>>(row, index)?.ok_or_else(|| {
            Error::Inconsistent(format!(
                "handoff observation for delivery {id} has NULL columns"
            ))
        })
    };
    let member = Observation {
        id,
        status: status(row, 1)?,
        checks: Checks {
            status: flag(2)?,
            owner: flag(3)?,
            version: flag(4)?,
            lease: flag(5)?,
            membership: flag(6)?,
            members_live: flag(7)?,
            request: flag(8)?,
        },
        applied: flag(9)?,
    };
    Ok(Settled {
        member: Some(member),
        held,
    })
}

impl Store {
    pub async fn claim_handoff_due(
        &self,
        max: u32,
        soft_claim: Duration,
    ) -> Result<Vec<HandoffClaim>, Error> {
        if max == 0 {
            return Err(Invalid::Limit.into());
        }
        let soft_claim = millis(soft_claim)?;
        let rows = self
            .lease()
            .await?
            .query(&CLAIM_DUE, &[&i64::from(max), &soft_claim])
            .await?;
        rows.iter().map(HandoffClaim::read).collect()
    }

    pub async fn complete_handoff(&self, claim: &HandoffClaim) -> Result<(), Error> {
        self.settle(
            Step {
                action: Action::HandoffComplete,
                statement: &COMPLETE,
            },
            claim,
            &[],
        )
        .await
    }

    pub async fn reschedule_handoff(
        &self,
        claim: &HandoffClaim,
        step: Duration,
        horizon: Duration,
    ) -> Result<(), Error> {
        let step = millis(step)?;
        let horizon = millis(horizon)?;
        self.settle(
            Step {
                action: Action::HandoffReschedule,
                statement: &RESCHEDULE,
            },
            claim,
            &[&step, &horizon],
        )
        .await
    }

    pub async fn reissue_after_handoff(
        &self,
        claim: &HandoffClaim,
        retry_after: Duration,
        error: &StoredError,
    ) -> Result<(), Error> {
        if claim.generation >= MAX_GENERATION {
            return Err(Error::GenerationExhausted);
        }
        let next_id =
            reissued_client_request_id(&claim.base_client_request_id, claim.generation + 1)
                .ok_or(Invalid::ReissueRequestId)?;
        let retry_after = retry_millis(retry_after);
        self.settle(
            Step {
                action: Action::HandoffReissue,
                statement: &REISSUE,
            },
            claim,
            &[&retry_after, &error.message(), &error.code(), &next_id],
        )
        .await
    }

    pub async fn dlq_after_handoff(
        &self,
        claim: &HandoffClaim,
        error: &StoredError,
    ) -> Result<Vec<String>, Error> {
        self.settle(
            Step {
                action: Action::HandoffDlq,
                statement: &DLQ,
            },
            claim,
            &[&error.message(), &error.code()],
        )
        .await?;
        Ok(releasable(&claim.claim_keys))
    }

    pub async fn quarantine_after_handoff(
        &self,
        claim: &HandoffClaim,
        error: &StoredError,
    ) -> Result<(), Error> {
        self.settle(
            Step {
                action: Action::HandoffQuarantine,
                statement: &QUARANTINE,
            },
            claim,
            &[&error.message(), &error.code()],
        )
        .await
    }

    pub async fn room_not_joined_after_handoff(
        &self,
        claim: &HandoffClaim,
        error: &StoredError,
    ) -> Result<(), Error> {
        self.settle(
            Step {
                action: Action::HandoffRoomPause,
                statement: &ROOM_NOT_JOINED,
            },
            claim,
            &[&error.message(), &error.code()],
        )
        .await
    }

    async fn settle(
        &self,
        step: Step<'_>,
        claim: &HandoffClaim,
        extra: &[&(dyn ToSql + Sync)],
    ) -> Result<(), Error> {
        if claim.delivery_ids.is_empty() {
            return Err(Invalid::NoDeliveries.into());
        }
        let mut params: Vec<&(dyn ToSql + Sync)> = vec![
            &claim.unit_id,
            &claim.check_token,
            &claim.client_request_id,
            &claim.iris_request_id,
            &claim.claim_xid,
        ];
        params.extend_from_slice(extra);
        let rows = self.lease().await?.query(step.statement, &params).await?;
        let mut held = false;
        let mut observed = Vec::with_capacity(rows.len());
        for row in &rows {
            let settled = settled(row)?;
            held = settled.held;
            observed.extend(settled.member);
        }
        match fence::check(step.action, &claim.delivery_ids, &observed) {
            Ok(()) => Ok(()),
            Err(miss) if held => Err(Error::CheckClosed(miss)),
            Err(miss) => Err(Error::Fence(miss)),
        }
    }
}
