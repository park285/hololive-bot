use std::time::{Duration, Instant};

use hololive_shared::migration::{LockConfig, LockError, ReleaseError, with_advisory_lock};
use hololive_shared::postgres::{Lease, Querier, Statement};

use crate::TestDatabase;

const KEY: i64 = 0x484F_4C4F_5445_5354;
const TRY: Statement = Statement::asset("SELECT pg_try_advisory_lock($1)");
const UNLOCK: Statement = Statement::asset("SELECT pg_advisory_unlock($1)");

async fn free(other: &Lease) -> bool {
    let acquired: bool = other.query_one(&TRY, &[&KEY]).await.expect("try").get(0);
    if acquired {
        other.query_one(&UNLOCK, &[&KEY]).await.expect("unlock");
    }
    acquired
}

async fn wait_free(other: &Lease) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !free(other).await {
        assert!(
            Instant::now() < deadline,
            "advisory lock was never released"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn leases(database: &TestDatabase) -> (Lease, Lease) {
    let pool = database.pool();
    (
        pool.acquire().await.expect("lease"),
        pool.acquire().await.expect("other"),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_lock_is_held_for_the_body_and_released_after_success_or_failure() {
    let database = TestDatabase::blank().await;
    let (mut lease, other) = leases(&database).await;
    let held = with_advisory_lock(&mut lease, LockConfig::new(KEY), async |_: &mut Lease| {
        Ok::<_, &str>(free(&other).await)
    })
    .await;
    assert!(matches!(held, Ok(false)));
    assert!(!lease.retires_on_release());
    assert!(free(&other).await);
    let failed = with_advisory_lock(&mut lease, LockConfig::new(KEY), async |_: &mut Lease| {
        Err::<(), _>("boom")
    })
    .await;
    assert!(matches!(failed, Err(LockError::Body("boom"))));
    assert!(!lease.retires_on_release());
    assert!(free(&other).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contention_times_out_and_waits_for_the_holder() {
    let database = TestDatabase::blank().await;
    let (mut lease, other) = leases(&database).await;
    assert!(
        other
            .query_one(&TRY, &[&KEY])
            .await
            .expect("hold")
            .get::<_, bool>(0)
    );
    let short = LockConfig {
        acquire: Duration::from_millis(200),
        ..LockConfig::new(KEY)
    };
    let busy = with_advisory_lock(&mut lease, short, async |_: &mut Lease| Ok::<_, ()>(())).await;
    assert!(matches!(busy, Err(LockError::Busy(_))));
    let holder = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        other.query_one(&UNLOCK, &[&KEY]).await.expect("unlock");
        other
    });
    let mut waiter = database.pool().acquire().await.expect("waiter");
    let acquired = with_advisory_lock(&mut waiter, LockConfig::new(KEY), async |_: &mut Lease| {
        Ok::<_, ()>(7)
    })
    .await;
    assert!(matches!(acquired, Ok(7)));
    drop(holder.await.expect("holder"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_body_retires_the_session_that_holds_the_lock() {
    let database = TestDatabase::blank().await;
    let (mut lease, other) = leases(&database).await;
    let abandoned = tokio::time::timeout(
        Duration::from_millis(200),
        with_advisory_lock(&mut lease, LockConfig::new(KEY), async |_: &mut Lease| {
            tokio::time::sleep(Duration::from_secs(10)).await;
            Ok::<_, ()>(())
        }),
    )
    .await;
    assert!(abandoned.is_err());
    assert!(lease.retires_on_release());
    assert!(!free(&other).await);
    drop(lease);
    wait_free(&other).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panicking_body_still_releases_the_lock() {
    let database = TestDatabase::blank().await;
    let (mut lease, other) = leases(&database).await;
    let task = tokio::spawn(async move {
        with_advisory_lock(
            &mut lease,
            LockConfig::new(KEY),
            async |held: &mut Lease| {
                assert!(held.retires_on_release(), "lock body probe");
                Ok::<_, ()>(())
            },
        )
        .await
        .ok();
        assert!(lease.retires_on_release(), "lock body probe");
    });
    assert!(task.await.is_err());
    wait_free(&other).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lock_lost_inside_the_body_reports_the_outcome_and_retires() {
    let database = TestDatabase::blank().await;
    let (mut lease, _other) = leases(&database).await;
    let lost = with_advisory_lock(
        &mut lease,
        LockConfig::new(KEY),
        async |held: &mut Lease| held.query_one(&UNLOCK, &[&KEY]).await.map(|_| 7),
    )
    .await;
    assert!(matches!(
        lost,
        Err(LockError::Release {
            outcome: Ok(7),
            error: ReleaseError::NotHeld,
        })
    ));
    assert!(lease.retires_on_release());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_earlier_retirement_survives_a_clean_release() {
    let database = TestDatabase::blank().await;
    let (mut lease, _other) = leases(&database).await;
    lease.set_retire_on_release(true);
    with_advisory_lock(&mut lease, LockConfig::new(KEY), async |_: &mut Lease| {
        Ok::<_, ()>(())
    })
    .await
    .expect("lock");
    assert!(lease.retires_on_release());
}
