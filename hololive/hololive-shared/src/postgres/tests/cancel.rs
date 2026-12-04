use std::time::{Duration, Instant};

use super::support;
use crate::postgres::{Error, Lease, Pool, Querier, SqlState, Statement};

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
    let mut options = support::options();
    options.pool.max_conns = 1;
    Pool::open(&support::server().config(), &options)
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
    let mut options = support::options();
    options.pool.max_conns = 1;
    options.cancel = None;
    let pool = Pool::open(&support::server().config(), &options)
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
