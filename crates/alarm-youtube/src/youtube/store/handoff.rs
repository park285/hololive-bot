use std::time::Duration;

use hololive_db::postgres::Querier;

use super::{connection::Store, error::StoreError, sql::millis};

mod claim;
mod settle;

pub use claim::HandoffClaim;
use claim::{CLAIM_DUE, at_least_millisecond};
pub use settle::{HandoffFailure, HandoffReason};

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
}

#[cfg(test)]
mod tests;
