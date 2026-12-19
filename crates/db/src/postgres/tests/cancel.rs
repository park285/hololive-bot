use std::time::{Duration, Instant};

use crate::postgres::fixture::{self, Proxy};
use crate::postgres::{CancelPolicy, Error, Lease, Pool, Querier, SqlState, Statement, Tls};

const SLEEP: Statement = Statement::asset("SELECT pg_sleep(5)");
const BACKEND: Statement = Statement::asset("SELECT pg_backend_pid()");
const ALIVE: Statement = Statement::asset("SELECT count(*) FROM pg_stat_activity WHERE pid = $1");

async fn backend(lease: &Lease) -> i32 {
    lease
        .query_one(&BACKEND, &[])
        .await
        .expect("backend pid")
        .get(0)
}

async fn single_connection_pool() -> Pool {
    let mut options = fixture::options();
    options.pool.max_conns = 1;
    Pool::open(&fixture::server().config(), &options)
        .await
        .expect("open pool")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deadline_cancels_on_the_server_and_keeps_the_connection() {
    let pool = single_connection_pool().await;
    let mut lease = pool.acquire().await.expect("lease");
    let pid = backend(&lease).await;
    let started = Instant::now();
    lease.set_deadline(started + Duration::from_millis(200));
    let error = lease.query(&SLEEP, &[]).await.expect_err("deadline");
    assert_eq!(error.code(), Some(&SqlState::QUERY_CANCELED));
    assert!(started.elapsed() < Duration::from_secs(2));
    lease.clear_deadline();
    assert_eq!(backend(&lease).await, pid);
    drop(lease);
    let again = pool.acquire().await.expect("reacquire");
    assert_eq!(backend(&again).await, pid);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deadline_without_cancel_policy_discards_the_connection() {
    let mut options = fixture::options();
    options.pool.max_conns = 1;
    options.cancel = None;
    let pool = Pool::open(&fixture::server().config(), &options)
        .await
        .expect("open pool");
    let mut lease = pool.acquire().await.expect("lease");
    let pid = backend(&lease).await;
    lease.set_deadline(Instant::now() + Duration::from_millis(100));
    assert!(matches!(
        lease.query(&SLEEP, &[]).await,
        Err(Error::DeadlineExceeded)
    ));
    drop(lease);
    let fresh = pool.acquire().await.expect("replacement");
    assert_ne!(backend(&fresh).await, pid);
    wait_until_gone(&fresh, pid).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_queries_never_return_their_connection_to_the_pool() {
    let pool = single_connection_pool().await;
    let lease = pool.acquire().await.expect("lease");
    let pid = backend(&lease).await;
    let abandoned =
        tokio::time::timeout(Duration::from_millis(100), lease.query(&SLEEP, &[])).await;
    assert!(abandoned.is_err());
    drop(lease);
    let fresh = pool.acquire().await.expect("replacement");
    assert_ne!(backend(&fresh).await, pid);
    wait_until_gone(&fresh, pid).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_transactions_never_return_their_connection_to_the_pool() {
    let pool = single_connection_pool().await;
    let mut lease = pool.acquire().await.expect("lease");
    let pid = backend(&lease).await;
    {
        let tx = lease.transaction().await.expect("begin");
        let abandoned =
            tokio::time::timeout(Duration::from_millis(100), tx.query(&SLEEP, &[])).await;
        assert!(abandoned.is_err());
    }
    drop(lease);
    let fresh = pool.acquire().await.expect("replacement");
    assert_ne!(backend(&fresh).await, pid);
    wait_until_gone(&fresh, pid).await;
}

async fn wait_until_gone(lease: &Lease, pid: i32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let alive: i64 = lease
            .query_one(&ALIVE, &[&pid])
            .await
            .expect("activity")
            .get(0);
        if alive == 0 {
            return;
        }
        assert!(Instant::now() < deadline, "backend {pid} still running");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expired_deadline_never_sends_the_statement() {
    let pool = single_connection_pool().await;
    let mut lease = pool.acquire().await.expect("lease");
    let pid = backend(&lease).await;
    lease
        .execute(
            &Statement::asset("CREATE TEMP TABLE late_probe (id int)"),
            &[],
        )
        .await
        .expect("temp table");
    lease.set_deadline(Instant::now());
    let refused = lease
        .execute(&Statement::asset("INSERT INTO late_probe VALUES (1)"), &[])
        .await;
    assert!(matches!(refused, Err(Error::DeadlineExceeded)));
    lease.clear_deadline();
    let rows: i64 = lease
        .query_one(&Statement::asset("SELECT count(*) FROM late_probe"), &[])
        .await
        .expect("count")
        .get(0);
    assert_eq!(rows, 0);
    assert_eq!(backend(&lease).await, pid);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_query_finishing_inside_the_cancel_delay_keeps_the_lease() {
    let mut options = fixture::options();
    options.pool.max_conns = 1;
    let cancel_delay = Duration::from_secs(10);
    options.cancel = Some(CancelPolicy {
        cancel_delay,
        deadline_delay: cancel_delay + Duration::from_secs(1),
    });
    let pool = Pool::open(&fixture::server().config(), &options)
        .await
        .expect("open pool");
    let mut lease = pool.acquire().await.expect("lease");
    let pid = backend(&lease).await;
    let started = Instant::now();
    lease.set_deadline(started + Duration::from_millis(100));
    lease
        .query(&Statement::asset("SELECT pg_sleep(0.3)"), &[])
        .await
        .expect("finished inside the cancel delay");
    assert!(started.elapsed() < cancel_delay);
    lease.clear_deadline();
    assert_eq!(backend(&lease).await, pid);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_that_may_still_land_retires_the_lease() {
    let server = fixture::server();
    let (proxy, port) = Proxy::start((server.host.clone(), server.port)).await;
    let mut options = fixture::options();
    options.pool.max_conns = 1;
    options.cancel = Some(CancelPolicy {
        cancel_delay: Duration::ZERO,
        deadline_delay: Duration::from_secs(2),
    });
    let pool = Pool::open(&server.config_at("127.0.0.1", port, Tls::Disable), &options)
        .await
        .expect("open pool through proxy");
    let mut lease = pool.acquire().await.expect("lease");
    proxy.swallow_new();
    lease.set_deadline(Instant::now() + Duration::from_millis(100));
    lease
        .query(&Statement::asset("SELECT pg_sleep(0.5)"), &[])
        .await
        .expect("finished although a cancel was sent");
    lease.clear_deadline();
    assert!(matches!(
        lease.query(&BACKEND, &[]).await,
        Err(Error::Discarded)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rollback_after_a_canceled_statement_reuses_the_connection() {
    let pool = single_connection_pool().await;
    let mut lease = pool.acquire().await.expect("lease");
    let pid = backend(&lease).await;
    lease.set_deadline(Instant::now() + Duration::from_millis(300));
    let tx = lease.transaction().await.expect("begin");
    let canceled = tx.query(&SLEEP, &[]).await.expect_err("deadline");
    assert_eq!(canceled.code(), Some(&SqlState::QUERY_CANCELED));
    tx.rollback().await.expect("rollback after cancel");
    lease.clear_deadline();
    assert_eq!(backend(&lease).await, pid);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_waits_for_abandoned_queries_to_be_canceled_on_the_server() {
    const LONG_SLEEP: Statement = Statement::asset("SELECT pg_sleep(30)");
    const ACTIVE: Statement = Statement::asset(
        "SELECT count(*) FROM pg_stat_activity WHERE pid = $1 AND state = 'active'",
    );
    let pool = single_connection_pool().await;
    let observer = single_connection_pool().await;
    let watcher = observer.acquire().await.expect("observer");
    let lease = pool.acquire().await.expect("lease");
    let pid = backend(&lease).await;
    let abandoned =
        tokio::time::timeout(Duration::from_millis(200), lease.query(&LONG_SLEEP, &[])).await;
    assert!(abandoned.is_err());
    drop(lease);
    assert!(pool.shutdown(Duration::from_secs(8)).await);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let active: i64 = watcher
            .query_one(&ACTIVE, &[&pid])
            .await
            .expect("activity")
            .get(0);
        if active == 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "abandoned query kept running after shutdown"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
