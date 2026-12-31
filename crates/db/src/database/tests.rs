use std::assert_matches;
use std::time::Duration;

use envutil::Env;
use hololive_shared::secret::Secret;
use hololive_shared::settings::PostgresSettings;

use crate::database::{
    DatabaseError, RuntimePool, maintenance_options, open_runtime, preflight, runtime_options,
};
use crate::postgres::{AcquirePolicy, CancelPolicy, ConfigError, Endpoint, RuntimeParams, Tls};

const BOT: RuntimePool<'static> = RuntimePool {
    name: "bot",
    reserved_conns: 1,
};

fn settings(min: i64, max: i64) -> PostgresSettings {
    PostgresSettings {
        host: "database.invalid".to_owned(),
        port: 1,
        socket_path: String::new(),
        user: "preflight_user".to_owned(),
        password: Secret::new(""),
        database: "preflight_db".to_owned(),
        ssl_mode: "disable".to_owned(),
        ssl_root_cert: String::new(),
        query_exec_mode: "cache_statement".to_owned(),
        pool_min_conns: min,
        pool_max_conns: max,
    }
}

fn env(vars: &[(&str, &str)]) -> Env {
    Env::from_pairs(vars.iter().copied())
}

#[test]
fn runtime_and_maintenance_policies_stay_separate() {
    let vars = env(&[("PGAPPNAME", " hololive-api ")]);
    let (config, runtime) = runtime_options(&settings(0, 2), BOT, &vars).expect("runtime");
    let expected = RuntimeParams::default()
        .set("statement_timeout", "30000")
        .and_then(|params| params.set("application_name", "hololive-api/bot"))
        .expect("params");
    assert_eq!(runtime.runtime_params, expected);
    assert_eq!(
        runtime.acquire,
        Some(AcquirePolicy {
            reserved_conns: 1,
            timeout: Duration::from_secs(5)
        })
    );
    assert_eq!(
        runtime.cancel,
        Some(CancelPolicy {
            cancel_delay: Duration::ZERO,
            deadline_delay: Duration::from_secs(1)
        })
    );
    assert_eq!((runtime.pool.min_conns, runtime.pool.max_conns), (0, 2));
    assert_eq!(config.password, None);
    let (_, maintenance) = maintenance_options(&settings(0, 2), &vars).expect("maintenance");
    assert_eq!(maintenance.runtime_params, RuntimeParams::default());
    assert_eq!((maintenance.acquire, maintenance.cancel), (None, None));
}

#[test]
fn the_process_name_defaults_to_hololive() {
    let (_, options) = runtime_options(
        &settings(0, 1),
        RuntimePool {
            name: "admin",
            reserved_conns: 0,
        },
        &env(&[]),
    )
    .expect("runtime");
    let expected = RuntimeParams::default()
        .set("statement_timeout", "30000")
        .and_then(|params| params.set("application_name", "hololive/admin"))
        .expect("params");
    assert_eq!(options.runtime_params, expected);
}

fn bounds_error(min: i64, max: i64) -> DatabaseError {
    maintenance_options(&settings(min, max), &env(&[])).expect_err("bounds")
}

type BoundsCase = (i64, i64, fn(&DatabaseError) -> bool);

#[test]
fn pool_bounds_reject_invalid_min_and_max_conns() {
    let cases: [BoundsCase; 4] = [
        (-1, 4, |err| {
            matches!(err, DatabaseError::MinConnsNegative(-1))
        }),
        (0, 0, |err| {
            matches!(err, DatabaseError::MaxConnsNotPositive(0))
        }),
        (0, -1, |err| {
            matches!(err, DatabaseError::MaxConnsNotPositive(-1))
        }),
        (3, 2, |err| {
            matches!(err, DatabaseError::MinConnsAboveMax { min: 3, max: 2 })
        }),
    ];
    for (min, max, check) in cases {
        let err = bounds_error(min, max);
        assert!(check(&err), "({min}, {max}): {err:?}");
    }
}

#[test]
fn preflight_uses_the_pool_reservation_without_dialing() {
    let vars = env(&[]);
    let admin = RuntimePool {
        name: "admin",
        reserved_conns: 0,
    };
    assert!(preflight(&settings(0, 1), admin, &vars).is_ok());
    let error = preflight(&settings(0, 1), BOT, &vars).expect_err("no ordinary capacity");
    assert_eq!(error.pool, "bot");
    assert_matches!(error.source, DatabaseError::Pool(_));
    assert!(preflight(&settings(0, 2), BOT, &vars).is_ok());
}

#[test]
fn preflight_rejects_bad_tls_and_missing_authorities() {
    let vars = env(&[]);
    let mut invalid = settings(0, 2);
    invalid.ssl_mode = "invalid".to_owned();
    let error = preflight(&invalid, BOT, &vars).expect_err("unsupported sslmode");
    assert_eq!(error.pool, "bot");
    assert_matches!(
        error.source,
        DatabaseError::Invalid(ConfigError::SslModeInvalid)
    );
    let mut missing = settings(0, 2);
    missing.ssl_mode = String::new();
    missing.ssl_root_cert = "/nonexistent/hololive-missing-ca.pem".to_owned();
    assert_matches!(
        preflight(&missing, BOT, &vars)
            .expect_err("missing authority")
            .source,
        DatabaseError::Pool(_),
    );
}

#[test]
fn endpoints_ports_and_unsupported_environment_are_checked() {
    let vars = env(&[]);
    let mut socket = settings(0, 2);
    socket.socket_path = "/run/postgresql".to_owned();
    socket.port = 5433;
    let (config, _) = maintenance_options(&socket, &vars).expect("socket");
    assert_eq!(
        config.endpoint,
        Endpoint::Socket {
            directory: "/run/postgresql".into(),
            port: 5433
        }
    );
    assert_eq!(config.tls, Tls::Disable);
    socket.ssl_mode = "verify-full".to_owned();
    let (config, _) = maintenance_options(&socket, &vars).expect("socket ignores sslmode");
    assert_eq!(config.tls, Tls::Disable);
    socket.ssl_mode = "invalid".to_owned();
    assert_matches!(
        maintenance_options(&socket, &vars),
        Err(DatabaseError::Invalid(_))
    );
}

#[test]
fn ports_outside_u16_are_rejected() {
    let vars = env(&[]);
    for port in [0, -1, 65_536] {
        let mut bad = settings(0, 2);
        bad.port = port;
        assert_matches!(
            maintenance_options(&bad, &vars),
            Err(DatabaseError::Port(found)) if found == port,
        );
    }
}

#[test]
fn unsupported_libpq_environment_is_rejected_when_set() {
    let error = maintenance_options(&settings(0, 2), &env(&[("PGOPTIONS", "-c work_mem=1GB")]))
        .expect_err("unsupported");
    assert_matches!(error, DatabaseError::Unsupported("PGOPTIONS"));
    assert!(maintenance_options(&settings(0, 2), &env(&[("PGOPTIONS", "")])).is_ok());
}

#[tokio::test]
async fn control_pools_reject_max_one_before_dialing() {
    for name in ["bot", "youtube_plane", "alarm_worker", "collector"] {
        let mut local = settings(0, 1);
        local.host = "127.0.0.1".to_owned();
        let pool = RuntimePool {
            name,
            reserved_conns: 1,
        };
        let error = open_runtime(&local, pool, &env(&[]))
            .await
            .expect_err("reserved");
        assert_matches!(error, DatabaseError::Pool(_), "{error}");
    }
}
