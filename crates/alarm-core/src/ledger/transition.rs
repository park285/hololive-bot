use std::time::Duration;

use hololive_db::postgres::{Json, Querier, Statement};
use serde::Serialize;

use super::fence::{self, Step};
use super::miss::Action;
use super::{
    connection::{Store, Worker},
    error::Error,
    model::{Claim, MAX_PER_SEND_UNIT, releasable},
    redact::StoredError,
    rows::{limit, millis, retry_millis, unique_ids},
};

const ROUTE_FAILURES: Statement = Statement::asset(include_str!("queries/route_failures.sql"));
const ROUTE_SENDING_FAILURES: Statement =
    Statement::asset(include_str!("queries/route_sending_failures.sql"));
const REQUEUE_PRE_SEND: Statement = Statement::asset(include_str!("queries/requeue_pre_send.sql"));
const RELEASE_LEASED: Statement = Statement::asset(include_str!("queries/release_leased.sql"));
const TERMINAL_DLQ: Statement =
    Statement::asset(include_str!("queries/repository_terminal_dlq.sql"));
const TERMINAL_QUARANTINE: Statement =
    Statement::asset(include_str!("queries/repository_terminal_quarantine.sql"));
const RECOVER_EXPIRED: Statement =
    Statement::asset(include_str!("queries/recover_expired_leased.sql"));
const QUARANTINE_STALE: Statement =
    Statement::asset(include_str!("queries/quarantine_stale_sending.sql"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    Retry(Duration),
    Dlq,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub id: i64,
    pub next_attempt: i32,
    pub disposition: Disposition,
    pub error: StoredError,
    pub claim_keys: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Requeue {
    pub claim: Claim,
    pub after: Duration,
    pub error: StoredError,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reissue {
    pub id: i64,
    pub next_attempt: i32,
    pub after: Duration,
    pub error: StoredError,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terminal {
    pub claim: Claim,
    pub error: StoredError,
}

#[derive(Debug, Serialize)]
pub(super) struct RouteRow<'a> {
    id: i64,
    attempt_count: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_after_ms: Option<i64>,
    error: &'a str,
    error_code: &'a str,
    target_status: &'static str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    mark_dlq: bool,
}

impl<'a> RouteRow<'a> {
    fn failure(failure: &'a Failure) -> Self {
        let (retry_after_ms, target_status) = match failure.disposition {
            Disposition::Retry(after) => (Some(retry_millis(after)), "retry"),
            Disposition::Dlq => (None, "dlq"),
        };
        Self {
            id: failure.id,
            attempt_count: failure.next_attempt,
            retry_after_ms,
            error: failure.error.message(),
            error_code: failure.error.code(),
            target_status,
            mark_dlq: failure.disposition == Disposition::Dlq,
        }
    }

    pub(super) fn retry(id: i64, attempt: i32, after: Duration, error: &'a StoredError) -> Self {
        Self {
            id,
            attempt_count: attempt,
            retry_after_ms: Some(retry_millis(after)),
            error: error.message(),
            error_code: error.code(),
            target_status: "retry",
            mark_dlq: false,
        }
    }

    pub(super) fn reissue(reissue: &'a Reissue) -> Self {
        Self::retry(
            reissue.id,
            reissue.next_attempt,
            reissue.after,
            &reissue.error,
        )
    }
}

#[derive(Debug, Serialize)]
struct TerminalRow<'a> {
    id: i64,
    attempt_count: i32,
    error: &'a str,
    error_code: &'a str,
}

fn dlq_release(failures: &[Failure], unapplied: &[i64]) -> Vec<String> {
    failures
        .iter()
        .filter(|failure| {
            failure.disposition == Disposition::Dlq && !unapplied.contains(&failure.id)
        })
        .flat_map(|failure| releasable(&failure.claim_keys))
        .collect()
}

impl Worker {
    pub async fn route_failures(&self, failures: &[Failure]) -> Result<Vec<String>, Error> {
        let step = Step {
            action: Action::RouteFailures,
            statement: &ROUTE_FAILURES,
        };
        self.route(failures, step).await
    }

    pub async fn route_sending_failures(&self, failures: &[Failure]) -> Result<Vec<String>, Error> {
        let step = Step {
            action: Action::RouteSendingFailures,
            statement: &ROUTE_SENDING_FAILURES,
        };
        self.route(failures, step).await
    }

    async fn route(&self, failures: &[Failure], step: Step<'_>) -> Result<Vec<String>, Error> {
        if failures.is_empty() {
            return Ok(Vec::new());
        }
        let ids = unique_ids(failures.iter().map(|failure| failure.id))?;
        let rows: Vec<RouteRow<'_>> = failures.iter().map(RouteRow::failure).collect();
        let lease = self.settlement_lease().await?;
        match fence::apply(&lease, step, &ids, &[&Json(&rows), &self.id()]).await {
            Ok(()) => Ok(dlq_release(failures, &[])),
            Err(Error::Fence(mut miss)) => {
                miss.release = dlq_release(failures, &miss.unapplied_ids());
                Err(Error::Fence(miss))
            }
            Err(error) => Err(error),
        }
    }

    pub async fn requeue_pre_send(&self, requeues: &[Requeue]) -> Result<(), Error> {
        if requeues.is_empty() {
            return Ok(());
        }
        let ids = unique_ids(requeues.iter().map(|requeue| requeue.claim.id))?;
        let rows: Vec<RouteRow<'_>> = requeues
            .iter()
            .map(|requeue| {
                RouteRow::retry(
                    requeue.claim.id,
                    requeue.claim.attempt,
                    requeue.after,
                    &requeue.error,
                )
            })
            .collect();
        let step = Step {
            action: Action::RequeuePreSend,
            statement: &REQUEUE_PRE_SEND,
        };
        let lease = self.settlement_lease().await?;
        fence::apply(&lease, step, &ids, &[&Json(&rows), &self.id()]).await
    }

    pub async fn release_leased(&self, claims: &[Claim]) -> Result<(), Error> {
        if claims.is_empty() {
            return Ok(());
        }
        let ids = unique_ids(claims.iter().map(|claim| claim.id))?;
        let step = Step {
            action: Action::ReleaseLeased,
            statement: &RELEASE_LEASED,
        };
        let lease = self.settlement_lease().await?;
        fence::apply(&lease, step, &ids, &[&Json(claims), &self.id()]).await
    }

    pub async fn move_to_dlq(&self, terminals: &[Terminal]) -> Result<(), Error> {
        let step = Step {
            action: Action::MoveToDlq,
            statement: &TERMINAL_DLQ,
        };
        self.terminal(terminals, step).await
    }

    pub async fn quarantine(&self, terminals: &[Terminal]) -> Result<(), Error> {
        let step = Step {
            action: Action::Quarantine,
            statement: &TERMINAL_QUARANTINE,
        };
        self.terminal(terminals, step).await
    }

    async fn terminal(&self, terminals: &[Terminal], step: Step<'_>) -> Result<(), Error> {
        if terminals.is_empty() {
            return Ok(());
        }
        let ids = unique_ids(terminals.iter().map(|terminal| terminal.claim.id))?;
        let rows: Vec<TerminalRow<'_>> = terminals
            .iter()
            .map(|terminal| TerminalRow {
                id: terminal.claim.id,
                attempt_count: terminal.claim.attempt,
                error: terminal.error.message(),
                error_code: terminal.error.code(),
            })
            .collect();
        let lease = self.settlement_lease().await?;
        fence::apply(&lease, step, &ids, &[&Json(&rows), &self.id()]).await
    }
}

impl Store {
    pub async fn recover_expired_leased(&self, max: u32) -> Result<u64, Error> {
        let max = limit(max)?;
        Ok(self
            .lease()
            .await?
            .execute(&RECOVER_EXPIRED, &[&max, &MAX_PER_SEND_UNIT])
            .await?)
    }

    pub async fn quarantine_stale_sending(
        &self,
        older_than: Duration,
        max: u32,
    ) -> Result<u64, Error> {
        let older_than = millis(older_than)?;
        Ok(self
            .lease()
            .await?
            .execute(&QUARANTINE_STALE, &[&i64::from(max), &older_than])
            .await?)
    }
}
