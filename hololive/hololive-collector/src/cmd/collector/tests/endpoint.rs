use std::assert_matches;
use std::path::PathBuf;
use std::time::Duration;

use envutil::Env;
use hololive_db::postgres::{Config, Direct, Endpoint, Querier, RuntimeParams, Tls};
use hololive_dbtest::{TestDatabase, cluster_lock};
use hololive_shared::secret::Secret;
use hololive_shared::settings::PostgresSettings;

use super::super::endpoint::{CheckError, allowed, prove, session_verified, settings};

type Fixture = (&'static str, &'static str, &'static str, &'static str, i64);

const ENDPOINTS: [Fixture; 4] = [
    (
        "collector-a",
        "hololive_collector_a",
        "100.100.1.8",
        "/etc/stack-secrets/hololive-bot/certs/postgres-ca.pem",
        5433,
    ),
    (
        "collector-b",
        "hololive_collector_b",
        "100.100.1.8",
        "/run/hololive-bot/certs/postgres-ca.pem",
        5433,
    ),
    (
        "collector-c",
        "hololive_collector_c",
        "holo-postgres",
        "/run/hololive-bot/certs/postgres-ca.pem",
        5432,
    ),
    (
        "collector-d",
        "hololive_collector_d",
        "100.100.1.8",
        "/run/hololive-bot/certs/postgres-ca.pem",
        5433,
    ),
];

type Mutation = fn(&mut PostgresSettings);

const MUTATIONS: [(&str, Mutation); 9] = [
    ("host", |db| "other-pooler".clone_into(&mut db.host)),
    ("port", |db| db.port = 6001),
    ("role", |db| "hololive_runtime".clone_into(&mut db.user)),
    ("database", |db| "postgres".clone_into(&mut db.database)),
    ("socket", |db| {
        "/run/postgresql".clone_into(&mut db.socket_path);
    }),
    ("password", |db| db.password = Secret::new("")),
    ("tls", |db| "require".clone_into(&mut db.ssl_mode)),
    ("ca", |db| "system".clone_into(&mut db.ssl_root_cert)),
    ("protocol", |db| {
        "simple_protocol".clone_into(&mut db.query_exec_mode);
    }),
];

fn settings_for(user: &str, host: &str, ca: &str, port: i64) -> PostgresSettings {
    PostgresSettings {
        host: host.to_owned(),
        port,
        socket_path: String::new(),
        user: user.to_owned(),
        password: Secret::new("fixture"),
        database: "hololive".to_owned(),
        ssl_mode: "verify-full".to_owned(),
        ssl_root_cert: ca.to_owned(),
        query_exec_mode: "cache_statement".to_owned(),
        pool_min_conns: 0,
        pool_max_conns: 0,
    }
}

#[test]
fn each_collector_accepts_only_its_own_endpoint() {
    for (instance, user, host, ca, port) in ENDPOINTS {
        let db = settings_for(user, host, ca, port);
        assert!(allowed(instance, &db), "{instance}");
        assert!(!allowed("collector-e", &db), "{instance}");
        for (name, mutate) in MUTATIONS {
            let mut invalid = db.clone();
            mutate(&mut invalid);
            assert!(!allowed(instance, &invalid), "{instance} {name}");
        }
    }
}

fn collector_c_env() -> Env {
    Env::from_pairs([
        ("COLLECTOR_INSTANCE_ID", "collector-c"),
        ("POSTGRES_HOST", "holo-postgres"),
        ("POSTGRES_USER", "hololive_collector_c"),
        ("POSTGRES_PASSWORD", "fixture"),
        (
            "POSTGRES_SSLROOTCERT",
            "/run/hololive-bot/certs/postgres-ca.pem",
        ),
    ])
}

#[test]
fn settings_resolve_the_verified_endpoint_and_role() {
    let (config, role) =
        settings(&collector_c_env(), &["PGAPPNAME".to_owned()]).expect("allowed endpoint");
    assert_eq!(role, "hololive_collector_c");
    assert_matches!(config.tls, Tls::VerifyFull { .. });
    assert_matches!(
        config.endpoint,
        Endpoint::Tcp { ref host, port: 5432 } if host == "holo-postgres",
    );
}

#[test]
fn settings_reject_unknown_collectors_and_libpq_overrides() {
    let unknown = Env::from_pairs([("COLLECTOR_INSTANCE_ID", "collector-e")]);
    assert_eq!(settings(&unknown, &[]).err(), Some(CheckError::Settings));
    assert_eq!(
        settings(&collector_c_env(), &["PGHOST".to_owned()]).err(),
        Some(CheckError::UnexpectedLibpqEnv)
    );
}

fn tls(mut config: Config, database: &str) -> Config {
    let Endpoint::Tcp { port, .. } = config.endpoint else {
        panic!("the test server listens on TCP");
    };
    let ca = std::env::var("HOLOLIVE_TEST_POSTGRES_CA")
        .expect("HOLOLIVE_TEST_POSTGRES_CA is required; run scripts/ci/rust-gate.sh");
    config.endpoint = Endpoint::Tcp {
        host: "localhost".to_owned(),
        port,
    };
    config.tls = Tls::VerifyFull {
        root_cert: PathBuf::from(ca).with_file_name("ca.pem"),
    };
    database.clone_into(&mut config.database);
    config
}

async fn verified(config: &Config, role: &str) -> Result<bool, CheckError> {
    let params = RuntimeParams::default()
        .set("application_name", "hololive-endpoint-test")
        .expect("params");
    let mut direct = Direct::connect(config, &params, Duration::from_secs(5))
        .await
        .expect("direct connection");
    let tx = direct
        .client()
        .build_transaction()
        .read_only(true)
        .start()
        .await
        .expect("read-only transaction");
    let verified = session_verified(&tx, role).await;
    tx.rollback().await.expect("rollback");
    direct.close().await;
    verified
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_outside_the_collector_identity_evaluates_to_false() {
    let database = TestDatabase::blank().await;
    let config = tls(database.config(), database.name());
    assert_eq!(verified(&config, "hololive_collector_c").await, Ok(false));
    assert_eq!(
        prove(&config, "hololive_collector_c").await,
        Err(CheckError::Identity)
    );
    let mut plaintext = config;
    plaintext.tls = Tls::Disable;
    assert_eq!(
        prove(&plaintext, "hololive_collector_c").await,
        Err(CheckError::Connect)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tls13_read_only_session_in_the_hololive_database_passes() {
    let _lock = cluster_lock("hololive-collector-endpoint-check").await;
    let database = TestDatabase::blank().await;
    let lease = database.pool().acquire().await.expect("admin lease");
    lease
        .batch_execute("CREATE DATABASE hololive")
        .await
        .expect("the test cluster must not already hold a hololive database");
    let config = tls(database.config(), "hololive");
    let role = config.user.clone();
    let outcome = prove(&config, &role).await;
    let probe = verified(&config, &role).await;
    lease
        .batch_execute("DROP DATABASE hololive WITH (FORCE)")
        .await
        .expect("drop hololive database");
    assert_eq!((outcome, probe), (Ok(()), Ok(true)));
}
