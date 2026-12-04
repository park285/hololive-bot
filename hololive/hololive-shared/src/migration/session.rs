use std::time::Duration;

use super::Error;
use crate::postgres::{Lease, Querier, Statement};

const LOCK_TIMEOUT: Statement = Statement::asset(include_str!("queries/set_lock_timeout.sql"));
const STATEMENT_TIMEOUT: Statement =
    Statement::asset(include_str!("queries/set_statement_timeout.sql"));

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionSettings {
    pub lock_timeout: Option<Duration>,
    pub statement_timeout: Option<Duration>,
}

impl SessionSettings {
    pub async fn apply(&self, lease: &mut Lease) -> Result<(), Error> {
        let settings = [
            ("lock_timeout", &LOCK_TIMEOUT, self.lock_timeout),
            (
                "statement_timeout",
                &STATEMENT_TIMEOUT,
                self.statement_timeout,
            ),
        ];
        for (setting, statement, value) in settings {
            let Some(value) = value.filter(|value| !value.is_zero()) else {
                continue;
            };
            lease.set_retire_on_release(true);
            lease
                .query_one(statement, &[&milliseconds(value)])
                .await
                .map_err(|source| Error::Session { setting, source })?;
        }
        Ok(())
    }
}

pub(super) fn milliseconds(value: Duration) -> String {
    format!("{}ms", value.as_nanos().div_ceil(1_000_000))
}
