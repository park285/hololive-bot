use std::time::{Duration, Instant, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_youtube_reconcile::live::finalize_due;

use super::super::super::Repository;
use super::super::super::error::Error;
use super::super::super::finalize::{lock_live_runtime, refresh_live_runtime};
use super::super::super::repository::{begin, finish};
use super::super::super::rows::column;
use super::{persist_decision, runtime_video_ids, state};

const NEXT_DUE: Statement = Statement::asset(include_str!(
    "../../queries/finalize_next_due_live_end_tx.sql"
));
const ACTION: &str = "finalize next due live end";

impl Repository {
    pub async fn finalize_next_due_live_end(
        &self,
        grace: Duration,
        deadline: Instant,
    ) -> Result<bool, Error> {
        let mut lease = self.lease(deadline, ACTION).await?;
        let tx = begin(&mut lease, ACTION).await?;
        let result = finalize_next(&tx, grace).await;
        finish(tx, ACTION, result).await
    }
}

async fn finalize_next(querier: &impl Querier, grace: Duration) -> Result<bool, Error> {
    lock_live_runtime(querier).await?;
    let Some(row) = querier
        .query_opt(&NEXT_DUE, &[])
        .await
        .map_err(Error::query("claim due live end"))?
    else {
        return Ok(false);
    };
    let video_id: String = column(&row, 0, "claim due live end")?;
    let now: SystemTime = column(&row, 1, "claim due live end")?;
    let state = state::load(querier, &[], std::slice::from_ref(&video_id)).await?;
    let Some(session) = state.sessions.get(&video_id) else {
        return Ok(false);
    };
    let (Some(candidate), Some(next_check)) = (
        session.clock.end_candidate_observation_id,
        session.clock.next_end_check_at,
    ) else {
        return Ok(false);
    };
    if next_check > now {
        return Ok(false);
    }
    if state
        .pending_ends
        .get(&video_id)
        .is_none_or(|pending| pending.observation_id != candidate)
    {
        return Err(Error::LiveEndCandidateInconsistent);
    }
    let stored = state.sessions.clone();
    let mut decision = finalize_due(state, now, grace);
    persist_decision(querier, &stored, &mut decision).await?;
    refresh_live_runtime(querier, &runtime_video_ids(&decision)).await?;
    Ok(true)
}
