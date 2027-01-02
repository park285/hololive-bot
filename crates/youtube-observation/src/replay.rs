use std::time::Instant;

use hololive_db::postgres::Statement;

use super::Repository;
use super::error::Error;
use super::repository::{begin, finish};
use super::rows::column;
use super::types::{ReplayEpoch, ReplayEpochActivation, ReplayEpochInput, validate_text};

const ACTIVATE: Statement = Statement::asset(include_str!("queries/activate_replay_epoch_tx.sql"));
const ACTION: &str = "activate source observation replay epoch";

impl Repository {
    pub async fn activate_replay_epoch(
        &self,
        input: &ReplayEpochInput,
        deadline: Instant,
    ) -> Result<ReplayEpochActivation, Error> {
        validate_text("activated by", &input.activated_by, 128)
            .and_then(|()| validate_text("reason", &input.reason, 1024))
            .map_err(Error::invalid(ACTION))?;
        let mut lease = self.lease(deadline, ACTION).await?;
        let tx = begin(&mut lease, ACTION).await?;
        let activation = activate(&tx, input).await;
        finish(tx, ACTION, activation).await
    }
}

async fn activate(
    querier: &impl hololive_db::postgres::Querier,
    input: &ReplayEpochInput,
) -> Result<ReplayEpochActivation, Error> {
    let row = querier
        .query_one(&ACTIVATE, &[&input.activated_by, &input.reason])
        .await
        .map_err(Error::query(ACTION))?;
    Ok(ReplayEpochActivation {
        epoch: ReplayEpoch {
            cutoff_received_at: column(&row, 0, ACTION)?,
            activated_by: column(&row, 1, ACTION)?,
            reason: column(&row, 2, ACTION)?,
        },
        activated: column(&row, 3, ACTION)?,
    })
}
