use hololive_shared::postgres::{Error, Pool, Querier, SqlState};

use super::rejected;
use crate::TestDatabase;

async fn try_lock(pool: &Pool, function: &str) -> Result<(), Error> {
    let mut lease = pool.acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("begin");
    let result = tx
        .batch_execute(&format!(
            "SET LOCAL lock_timeout = '200ms'; SELECT {function}()"
        ))
        .await;
    tx.rollback().await.expect("rollback");
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_live_runtime_lock_admits_readers_together_and_writers_alone() {
    let database = TestDatabase::new().await;
    let pool = database.pool();
    let mut holder = pool.acquire().await.expect("holder lease");
    let tx = holder.transaction().await.expect("begin holder");
    tx.batch_execute("SELECT lock_youtube_live_runtime_state_shared()")
        .await
        .expect("shared holder");
    try_lock(pool, "lock_youtube_live_runtime_state_shared")
        .await
        .expect("second shared holder");
    rejected(
        try_lock(pool, "lock_youtube_live_runtime_state").await,
        &SqlState::LOCK_NOT_AVAILABLE,
        "exclusive behind a shared holder",
    );
    tx.rollback().await.expect("release holder");
    try_lock(pool, "lock_youtube_live_runtime_state")
        .await
        .expect("exclusive after release");
}
