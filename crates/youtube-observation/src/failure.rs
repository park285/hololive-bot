use std::time::{Duration, Instant};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::sourceobservation::Status;

use super::error::Error;
use super::repository::Repository;
use super::types::{DeadLetterInput, MAX_ATTEMPTS, ReleaseInput, RetryInput};

const RETRY: Statement = Statement::asset(include_str!("queries/retry.sql"));
const RETRY_EXHAUSTED: Statement =
    Statement::asset(include_str!("queries/repository_retry_exhausted.sql"));
const RELEASE: Statement = Statement::asset(include_str!("queries/release.sql"));
const PERSIST_DEAD_LETTER: Statement =
    Statement::asset(include_str!("queries/persist_dead_letter.sql"));

pub const ATTEMPTS_EXHAUSTED: &str = "attempts_exhausted";
pub const REPLAY_EPOCH_EXPIRED: &str = "replay_epoch_expired";

const RETRY_ACTION: &str = "retry source observation";
const DEAD_LETTER_ACTION: &str = "dead letter source observation";
const RELEASE_ACTION: &str = "release source observation";

impl Repository {
    pub async fn retry(&self, input: &RetryInput, deadline: Instant) -> Result<Status, Error> {
        input
            .validate()
            .map_err(Error::invalid("validate source observation retry"))?;
        let lease = self.control_lease(deadline, RETRY_ACTION).await?;
        let (row, status) = if input.attempt_count >= MAX_ATTEMPTS {
            let row = lease
                .query_opt(
                    &RETRY_EXHAUSTED,
                    &[
                        &input.observation_id,
                        &input.lease_token,
                        &input.error_detail,
                        &input.attempt_count,
                        &ATTEMPTS_EXHAUSTED,
                    ],
                )
                .await;
            (row, Status::DeadLetter)
        } else {
            let row = lease
                .query_opt(
                    &RETRY,
                    &[
                        &input.observation_id,
                        &input.lease_token,
                        &millis(input.delay),
                        &input.error_code,
                        &input.error_detail,
                        &input.attempt_count,
                    ],
                )
                .await;
            (row, Status::Pending)
        };
        row.map_err(Error::query(RETRY_ACTION))?
            .map(|_| status)
            .ok_or(Error::ClaimLost)
    }

    pub async fn release(&self, input: &ReleaseInput, deadline: Instant) -> Result<(), Error> {
        input
            .validate()
            .map_err(Error::invalid("validate source observation release"))?;
        let lease = self.control_lease(deadline, RELEASE_ACTION).await?;
        lease
            .query_opt(
                &RELEASE,
                &[
                    &input.observation_id,
                    &input.lease_token,
                    &input.attempt_count,
                ],
            )
            .await
            .map_err(Error::query(RELEASE_ACTION))?
            .map(drop)
            .ok_or(Error::ClaimLost)
    }

    pub async fn dead_letter(
        &self,
        input: &DeadLetterInput,
        deadline: Instant,
    ) -> Result<(), Error> {
        input
            .validate()
            .map_err(Error::invalid("validate source observation dead letter"))?;
        let lease = self.control_lease(deadline, DEAD_LETTER_ACTION).await?;
        persist_dead_letter(&lease, input).await
    }
}

pub async fn persist_dead_letter(
    querier: &impl Querier,
    input: &DeadLetterInput,
) -> Result<(), Error> {
    input
        .validate()
        .map_err(Error::invalid("validate source observation dead letter"))?;
    querier
        .query_opt(
            &PERSIST_DEAD_LETTER,
            &[
                &input.observation_id,
                &input.lease_token,
                &input.error_code,
                &input.error_detail,
            ],
        )
        .await
        .map_err(Error::query(DEAD_LETTER_ACTION))?
        .map(drop)
        .ok_or(Error::ClaimLost)
}

pub fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}
