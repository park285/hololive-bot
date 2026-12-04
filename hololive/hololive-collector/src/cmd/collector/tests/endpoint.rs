use std::path::PathBuf;

use envutil::Env;
use hololive_dbtest::TestDatabase;
use hololive_shared::postgres::{Endpoint, Password, Tls};
use hololive_shared::settings::PostgresSettings;

use super::super::endpoint::{CheckError, allowed, prove, settings};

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
    ("password", |db| db.password = Password::new("")),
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
        password: Password::new("fixture"),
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
    Env::from_vars([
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
    assert!(matches!(config.tls, Tls::VerifyFull { .. }));
    assert!(matches!(
        config.endpoint,
        Endpoint::Tcp { ref host, port: 5432 } if host == "holo-postgres"
    ));
}

#[test]
fn settings_reject_unknown_collectors_and_libpq_overrides() {
    let unknown = Env::from_vars([("COLLECTOR_INSTANCE_ID", "collector-e")]);
    assert_eq!(settings(&unknown, &[]).err(), Some(CheckError::Settings));
    assert_eq!(
        settings(&collector_c_env(), &["PGHOST".to_owned()]).err(),
        Some(CheckError::UnexpectedLibpqEnv)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_outside_the_collector_identity_fails_the_backend_check() {
    let database = TestDatabase::blank().await;
    let mut config = database.config();
    let Endpoint::Tcp { port, .. } = config.endpoint else {
        panic!("the test server listens on TCP");
    };
    config.endpoint = Endpoint::Tcp {
        host: "localhost".to_owned(),
        port,
    };
    let ca = std::env::var("HOLOLIVE_TEST_POSTGRES_CA")
        .expect("HOLOLIVE_TEST_POSTGRES_CA is required; run scripts/ci/rust-gate.sh");
    config.tls = Tls::VerifyFull {
        root_cert: PathBuf::from(ca).with_file_name("ca.pem"),
    };
    assert_eq!(
        prove(&config, "hololive_collector_c").await,
        Err(CheckError::Identity)
    );
    config.tls = Tls::Disable;
    assert_eq!(
        prove(&config, "hololive_collector_c").await,
        Err(CheckError::Connect)
    );
}
