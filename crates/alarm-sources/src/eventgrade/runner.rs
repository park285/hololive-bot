use std::time::Duration;

use hololive_alarm_core::ledger::Publisher;
use hololive_db::postgres::Pool;
use hololive_model::contracts::alarm::GradeRegion;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use super::{
    consume,
    finalize::{FinalizeError, Published, decide, publish},
};

const INTERVAL: Duration = Duration::from_secs(10);
const BATCH: usize = 50;
const REGIONS: [GradeRegion; 3] = [GradeRegion::Jp, GradeRegion::Us, GradeRegion::As];

pub async fn run(pool: Pool, publisher: Publisher, token: CancellationToken) {
    let mut ticks = tokio::time::interval(INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = token.cancelled() => return,
            _ = ticks.tick() => {}
        }
        tokio::select! {
            () = token.cancelled() => return,
            () = tick(&pool, &publisher) => {}
        }
    }
}

async fn tick(pool: &Pool, publisher: &Publisher) {
    let mut consumed = Vec::with_capacity(REGIONS.len());
    for region in REGIONS {
        if consume_region(pool, region).await {
            consumed.push(region);
        }
    }
    finalize(pool, publisher, consumed).await;
}

async fn finalize(pool: &Pool, publisher: &Publisher, consumed: Vec<GradeRegion>) {
    for region in consumed {
        if let Err(error) = decide(pool, region).await {
            tracing::error!(region = region.into_str(), %error, "event grade decision failed");
        }
    }
    report(publish(pool, publisher).await);
}

fn report(published: Result<Published, FinalizeError>) {
    let failures = match published {
        Ok(published) => published.failures,
        Err(error) => vec![error],
    };
    for failure in failures {
        tracing::error!(error = %failure, "event grade finalization failed");
    }
}

async fn consume_region(pool: &Pool, region: GradeRegion) -> bool {
    let consumed = match consume(pool, region, BATCH).await {
        Ok(consumed) => consumed,
        Err(error) => {
            tracing::error!(region = region.into_str(), %error, "event grade consumption stopped");
            return false;
        }
    };
    if consumed.rejected > 0 {
        tracing::warn!(
            region = region.into_str(),
            count = consumed.rejected,
            "event grade observations rejected"
        );
    }
    let Some(stop) = consumed.stopped else {
        return true;
    };
    tracing::error!(region = region.into_str(), error = %stop, "event grade consumption stopped");
    false
}
