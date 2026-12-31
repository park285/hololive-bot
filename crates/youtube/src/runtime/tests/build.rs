use std::assert_matches;
use std::sync::Arc;
use std::time::Duration;

use hololive_db::postgres::Pool;
use hololive_shared::failure::render;
use hololive_shared::health::Health;
use hololive_shared::runtimepolicy::{POSTGRES_RUNTIME_ROLE_USER, POSTGRES_SCRAPER_ROLE_USER};
use tokio_util::sync::CancellationToken;

use super::super::config::{Config, Invalid};
use super::super::{Error, Parts, Runtime};
use super::support::{config, database};

fn parts(pool: &Pool, user: &str) -> Parts {
    Parts {
        pool: pool.clone(),
        postgres_user: user.to_owned(),
        health: Arc::new(Health::new("test")),
        wakeup: None,
    }
}

async fn build(pool: &Pool, user: &str, config: Config) -> Result<Runtime, Error> {
    Runtime::build(parts(pool, user), config).await
}

#[tokio::test]
async fn build_fails_closed_on_a_budget_without_a_reserved_connection() {
    let (_db, pool) = database().await;
    let mut config = config();
    config.db_operation_concurrency = config.pool.max_conns;
    let error = build(&pool, POSTGRES_RUNTIME_ROLE_USER, config)
        .await
        .err()
        .expect("invalid budget");
    assert_matches!(error, Error::Invalid(_), "{error:?}");
    assert!(
        render(&error).contains("leave one pool connection reserved"),
        "{}",
        render(&error)
    );
}

#[tokio::test]
async fn build_fails_closed_on_any_role_but_the_runtime_role() {
    let (_db, pool) = database().await;
    for user in [POSTGRES_SCRAPER_ROLE_USER, "postgres_admin"] {
        let error = build(&pool, user, config())
            .await
            .err()
            .expect("wrong role");
        assert_matches!(error, Error::Role, "{user}: {error:?}");
        assert!(
            render(&error).contains(POSTGRES_RUNTIME_ROLE_USER),
            "{user}"
        );
    }
}

#[tokio::test]
async fn enabled_plane_builds_on_the_runtime_role_and_stops_on_shutdown() {
    let (_db, pool) = database().await;
    let runtime = build(&pool, POSTGRES_RUNTIME_ROLE_USER, config())
        .await
        .expect("build");
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    let result = runtime.run(shutdown).await;
    assert!(result.is_ok(), "{result:?}");
}

type ConfigCase = (&'static str, fn(&mut Config), Invalid);

const INVALID_CASES: [ConfigCase; 10] = [
    (
        "timeout below 1s",
        |c| c.transaction_timeout = Duration::from_millis(500),
        Invalid::TransactionTimeout,
    ),
    (
        "timeout above 1m",
        |c| c.transaction_timeout = Duration::from_secs(61),
        Invalid::TransactionTimeout,
    ),
    (
        "zero workers",
        |c| c.consumer_workers = 0,
        Invalid::ConsumerWorkers,
    ),
    (
        "workers above 16",
        |c| c.consumer_workers = 17,
        Invalid::ConsumerWorkers,
    ),
    (
        "zero batch",
        |c| c.claim_batch_size = 0,
        Invalid::ClaimBatchSize,
    ),
    (
        "batch above 100",
        |c| c.claim_batch_size = 101,
        Invalid::ClaimBatchSize,
    ),
    (
        "zero interval",
        |c| c.claim_interval = Duration::ZERO,
        Invalid::ClaimInterval,
    ),
    (
        "interval above 24h",
        |c| c.claim_interval = Duration::from_hours(25),
        Invalid::ClaimInterval,
    ),
    (
        "lease below 1s",
        |c| c.claim_lease = Duration::from_millis(500),
        Invalid::ClaimLease,
    ),
    (
        "lease above 1h",
        |c| c.claim_lease = Duration::from_hours(2),
        Invalid::ClaimLease,
    ),
];

#[test]
fn config_validate_enforces_worker_and_timeout_bounds() {
    for (name, mutate, want) in INVALID_CASES {
        let mut cfg = config();
        mutate(&mut cfg);
        assert_eq!(cfg.validate(), Err(want), "{name}");
    }
    let mut disabled = config();
    disabled.enabled = false;
    disabled.consumer_workers = 0;
    assert!(disabled.validate().is_ok());
}
