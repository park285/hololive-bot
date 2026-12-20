use std::time::{Duration, Instant};

use crate::postgres::fixture::{self, Proxy};
use crate::postgres::{
    AcquirePolicy, Endpoint, Error, Pool, PoolMetricKind, Querier, RuntimeParams, Statement, Tls,
};

const BACKEND: Statement = Statement::asset("SELECT pg_backend_pid()");
const SLOW_CONNECT: Statement = Statement::asset("SELECT pg_sleep(0.5)");

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_ping_waits_for_a_slow_first_connection_past_the_acquire_timeout() {
    let mut options = fixture::options();
    options.pool.max_conns = 2;
    options.after_connect = Some(SLOW_CONNECT);
    options.acquire = Some(AcquirePolicy {
        reserved_conns: 1,
        timeout: Duration::from_millis(100),
    });
    let pool = Pool::open(&fixture::server().config(), &options)
        .await
        .expect("startup ping is bounded by startup_ping_timeout");
    let held = pool
        .acquire()
        .await
        .expect("connection opened by the startup ping");
    assert!(matches!(
        pool.acquire_control().await,
        Err(Error::AcquireTimeout)
    ));
    drop(held);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_acquires_leave_reserved_capacity_for_control() {
    let mut options = fixture::options();
    options.pool.max_conns = 2;
    options.acquire = Some(AcquirePolicy {
        reserved_conns: 1,
        timeout: Duration::from_millis(300),
    });
    let pool = Pool::open(&fixture::server().config(), &options)
        .await
        .expect("open pool");
    let ordinary = pool.acquire().await.expect("ordinary");
    let started = Instant::now();
    assert!(matches!(pool.acquire().await, Err(Error::AcquireTimeout)));
    assert!(started.elapsed() < Duration::from_secs(1));
    let control = pool.acquire_control().await.expect("control lane");
    assert!(matches!(
        pool.acquire_control().await,
        Err(Error::AcquireTimeout)
    ));
    assert!((fixture::metric(&pool, "canceled_acquires_total", None) - 2.0).abs() < f64::EPSILON);
    drop(ordinary);
    let next = pool
        .acquire()
        .await
        .expect("permit returned with the lease");
    drop((next, control));
    assert!((fixture::metric(&pool, "acquires_total", None) - 4.0).abs() < f64::EPSILON);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acquire_until_bounds_the_wait_and_hands_the_deadline_to_the_lease() {
    let mut options = fixture::options();
    options.pool.max_conns = 1;
    let pool = Pool::open(&fixture::server().config(), &options)
        .await
        .expect("open pool");
    let held = pool.acquire().await.expect("held");
    let started = Instant::now();
    assert!(matches!(
        pool.acquire_until(started + Duration::from_millis(300))
            .await,
        Err(Error::DeadlineExceeded)
    ));
    assert!(started.elapsed() < Duration::from_secs(1));
    drop(held);
    let deadline = Instant::now() + Duration::from_millis(300);
    let lease = pool.acquire_until(deadline).await.expect("free slot");
    tokio::time::sleep_until(deadline.into()).await;
    assert!(matches!(
        lease.query(&BACKEND, &[]).await,
        Err(Error::DeadlineExceeded)
    ));
}

fn reserved_lane_options(timeout: Duration) -> crate::postgres::Options {
    let mut options = fixture::options();
    options.pool.max_conns = 2;
    options.acquire = Some(AcquirePolicy {
        reserved_conns: 1,
        timeout,
    });
    options
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acquire_control_until_uses_the_reserved_lane_and_hands_the_deadline_to_the_lease() {
    let pool = Pool::open(
        &fixture::server().config(),
        &reserved_lane_options(Duration::from_secs(10)),
    )
    .await
    .expect("open pool");
    let held = pool.acquire().await.expect("ordinary");
    drop(pool.acquire_control().await.expect("warm control slot"));
    let started = Instant::now();
    assert!(matches!(
        pool.acquire_until(started + Duration::from_millis(300))
            .await,
        Err(Error::DeadlineExceeded)
    ));
    let deadline = Instant::now() + Duration::from_millis(300);
    let lease = pool
        .acquire_control_until(deadline)
        .await
        .expect("reserved control slot");
    assert_eq!(lease.deadline(), Some(deadline));
    assert!(matches!(
        pool.acquire_control_until(Instant::now() + Duration::from_millis(100))
            .await,
        Err(Error::DeadlineExceeded)
    ));
    tokio::time::sleep_until(deadline.into()).await;
    assert!(matches!(
        lease.query(&BACKEND, &[]).await,
        Err(Error::DeadlineExceeded)
    ));
    drop(held);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_the_pool_wakes_ordinary_lane_waiters() {
    let pool = Pool::open(
        &fixture::server().config(),
        &reserved_lane_options(Duration::from_secs(10)),
    )
    .await
    .expect("open pool");
    let held = pool.acquire().await.expect("ordinary");
    let waiter = tokio::spawn({
        let pool = pool.clone();
        async move { pool.acquire().await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    pool.close();
    let outcome = waiter.await.expect("waiter task");
    assert!(matches!(outcome, Err(Error::PoolClosed)), "{outcome:?}");
    assert!(started.elapsed() < Duration::from_secs(1));
    drop(held);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_on_a_saturated_ordinary_lane_counts_as_an_empty_acquire() {
    let pool = Pool::open(
        &fixture::server().config(),
        &reserved_lane_options(Duration::from_secs(5)),
    )
    .await
    .expect("open pool");
    let ordinary = pool.acquire().await.expect("ordinary");
    drop(pool.acquire_control().await.expect("control"));
    let before = fixture::metric(&pool, "empty_acquires_total", None);
    let waiter = tokio::spawn({
        let pool = pool.clone();
        async move { pool.acquire().await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(ordinary);
    drop(
        waiter
            .await
            .expect("waiter task")
            .expect("ordinary after release"),
    );
    let after = fixture::metric(&pool, "empty_acquires_total", None);
    assert!(
        (after - before - 1.0).abs() < f64::EPSILON,
        "{before} -> {after}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn topping_up_min_conns_leaves_idle_connections_available() {
    let mut options = fixture::options();
    options.pool.min_conns = 3;
    options.after_connect = Some(Statement::asset("SELECT pg_sleep(1)"));
    let pool = Pool::open(&fixture::server().config(), &options)
        .await
        .expect("open pool");
    tokio::time::sleep(Duration::from_millis(150)).await;
    let started = Instant::now();
    let lease = pool.acquire().await.expect("idle connection");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "acquire took {elapsed:?}"
    );
    drop(lease);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abandoned_lease_keeps_its_slot_until_the_connection_is_dropped() {
    let server = fixture::server();
    let (proxy, port) = Proxy::start((server.host.clone(), server.port)).await;
    let mut options = fixture::options();
    options.pool.max_conns = 1;
    options.cancel = None;
    let tls = Tls::VerifyFull {
        root_cert: fixture::ca("ca.pem"),
    };
    let pool = Pool::open(&server.config_at("localhost", port, tls), &options)
        .await
        .expect("open pool through proxy");
    let mut lease = pool.acquire().await.expect("lease");
    lease.set_deadline(Instant::now() + Duration::from_millis(100));
    assert!(matches!(
        lease
            .query(&Statement::asset("SELECT pg_sleep(5)"), &[])
            .await,
        Err(Error::DeadlineExceeded)
    ));
    proxy.swallow_new();
    drop(lease);
    assert!((fixture::metric(&pool, "conns", Some("acquired")) - 1.0).abs() < f64::EPSILON);
    let blocked = tokio::time::timeout(Duration::from_millis(300), pool.acquire()).await;
    assert!(blocked.is_err());
    assert!((fixture::metric(&pool, "new_conns_total", None) - 1.0).abs() < f64::EPSILON);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_half_open_idle_connection_cannot_stall_acquire() {
    let server = fixture::server();
    let (proxy, port) = Proxy::start((server.host.clone(), server.port)).await;
    let pool = Pool::open(
        &server.config_at("127.0.0.1", port, Tls::Disable),
        &fixture::options(),
    )
    .await
    .expect("open pool through proxy");
    let first: i32 = pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&BACKEND, &[])
        .await
        .expect("pid")
        .get(0);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    proxy.freeze_existing();
    let started = Instant::now();
    let lease = pool.acquire().await.expect("replacement connection");
    let elapsed = started.elapsed();
    let second: i32 = lease.query_one(&BACKEND, &[]).await.expect("pid").get(0);
    assert_ne!(first, second);
    assert!(elapsed < Duration::from_secs(3), "acquire took {elapsed:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_connections_are_replaced_and_counted() {
    let mut options = fixture::options();
    options.pool.max_lifetime = Duration::from_millis(200);
    let pool = Pool::open(&fixture::server().config(), &options)
        .await
        .expect("open pool");
    let first: i32 = pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&BACKEND, &[])
        .await
        .expect("pid")
        .get(0);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let second: i32 = pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&BACKEND, &[])
        .await
        .expect("pid")
        .get(0);
    assert_ne!(first, second);
    assert!(fixture::metric(&pool, "max_lifetime_destroy_total", None) >= 1.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn maintenance_trims_idle_connections_down_to_min_conns() {
    let mut options = fixture::options();
    options.pool.min_conns = 1;
    options.pool.max_conns = 3;
    options.pool.max_idle = Duration::from_millis(200);
    options.pool.health_check_period = Duration::from_millis(100);
    let pool = Pool::open(&fixture::server().config(), &options)
        .await
        .expect("open pool");
    let leases = Box::pin(futures_three(&pool)).await;
    drop(leases);
    tokio::time::sleep(Duration::from_millis(900)).await;
    let total = fixture::metric(&pool, "conns", Some("idle"))
        + fixture::metric(&pool, "conns", Some("acquired"));
    assert!(
        (total - 1.0).abs() < f64::EPSILON,
        "pool kept {total} connections"
    );
    assert!(fixture::metric(&pool, "max_idle_destroy_total", None) >= 2.0);
    assert!(fixture::metric(&pool, "new_conns_total", None) >= 3.0);
}

async fn futures_three(pool: &Pool) -> Vec<crate::postgres::Lease> {
    let (a, b, c) = tokio::join!(pool.acquire(), pool.acquire(), pool.acquire());
    vec![a.expect("first"), b.expect("second"), c.expect("third")]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn min_conns_are_opened_in_the_background() {
    let mut options = fixture::options();
    options.pool.min_conns = 3;
    let pool = Pool::open(&fixture::server().config(), &options)
        .await
        .expect("open pool");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if fixture::metric(&pool, "conns", Some("idle")) >= 3.0 {
            return;
        }
        assert!(Instant::now() < deadline, "min conns never opened");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

const TERMINATE_PEERS: Statement = Statement::asset(
    "SELECT count(pg_terminate_backend(pid))::int8 FROM pg_stat_activity
     WHERE application_name = 'hololive-refill-test' AND pid <> pg_backend_pid()",
);

async fn settles(pool: &Pool, idle: f64, opened: f64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while fixture::metric(pool, "conns", Some("idle")) < idle
        || fixture::metric(pool, "new_conns_total", None) < opened
    {
        assert!(Instant::now() < deadline, "pool never refilled");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn maintenance_refills_min_conns_beside_surviving_idle_connections() {
    let mut options = fixture::options();
    options.pool.min_conns = 3;
    options.pool.health_check_period = Duration::from_millis(100);
    options.runtime_params = RuntimeParams::default()
        .set("application_name", "hololive-refill-test")
        .expect("params");
    let pool = Pool::open(&fixture::server().config(), &options)
        .await
        .expect("open pool");
    settles(&pool, 3.0, 3.0).await;
    let terminated: i64 = pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&TERMINATE_PEERS, &[])
        .await
        .expect("terminate")
        .get(0);
    assert_eq!(terminated, 2);
    settles(&pool, 3.0, 5.0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metric_visitor_reports_every_series() {
    let pool = Pool::open(&fixture::server().config(), &fixture::options())
        .await
        .expect("open pool");
    let mut seen = Vec::new();
    pool.visit_metrics(|metric| seen.push((metric.suffix, metric.state, metric.kind)));
    let expected = [
        ("acquires_total", None, PoolMetricKind::Counter),
        (
            "acquire_duration_seconds_total",
            None,
            PoolMetricKind::Counter,
        ),
        ("empty_acquires_total", None, PoolMetricKind::Counter),
        (
            "empty_acquire_wait_seconds_total",
            None,
            PoolMetricKind::Counter,
        ),
        ("canceled_acquires_total", None, PoolMetricKind::Counter),
        ("conns", Some("acquired"), PoolMetricKind::Gauge),
        ("conns", Some("idle"), PoolMetricKind::Gauge),
        ("conns", Some("constructing"), PoolMetricKind::Gauge),
        ("max_conns", None, PoolMetricKind::Gauge),
        ("new_conns_total", None, PoolMetricKind::Counter),
        ("max_lifetime_destroy_total", None, PoolMetricKind::Counter),
        ("max_idle_destroy_total", None, PoolMetricKind::Counter),
    ];
    assert_eq!(seen, expected);
    assert!((fixture::metric(&pool, "max_conns", None) - 4.0).abs() < f64::EPSILON);
    assert!((fixture::metric(&pool, "empty_acquires_total", None) - 1.0).abs() < f64::EPSILON);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_against_a_silent_server_is_bounded() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            tokio::spawn(hold_silently(socket));
        }
    });
    let server = fixture::server();
    let mut options = fixture::options();
    options.pool.min_conns = 2;
    options.startup_ping_timeout = Duration::from_millis(500);
    let modes = [
        Tls::Disable,
        Tls::VerifyFull {
            root_cert: fixture::ca("ca.pem"),
        },
    ];
    for tls in modes {
        let started = Instant::now();
        let failed = Pool::open(&server.config_at("localhost", port, tls), &options).await;
        assert!(failed.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unix_socket_endpoints_connect_without_tls() {
    let server = fixture::server();
    let mut config = server.config();
    config.endpoint = Endpoint::Socket {
        directory: fixture::socket_dir(),
        port: 5432,
    };
    let pool = Pool::open(&config, &fixture::options())
        .await
        .expect("open pool over the unix socket");
    let lease = pool.acquire().await.expect("lease");
    let row = lease
        .query_one(&Statement::asset("SELECT inet_server_addr() IS NULL"), &[])
        .await
        .expect("socket session");
    assert!(row.get::<_, bool>(0));
}

async fn hold_silently(socket: tokio::net::TcpStream) {
    std::future::pending::<()>().await;
    drop(socket);
}
