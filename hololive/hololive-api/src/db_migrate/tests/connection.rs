use std::assert_matches;
use std::time::Duration;

use hololive_db::postgres::{ConfigError, Endpoint, Tls};
use hololive_shared::secret::Secret;

use super::env;
use crate::db_migrate::ConnectionError;
use crate::db_migrate::connection::{Login, admin, migrator};

const SOCKET: [(&str, &str); 3] = [
    ("PGPASSWORD", "migration-password-sentinel"),
    ("PGHOST", "/var/run/postgresql"),
    ("PGSSLMODE", "disable"),
];

#[test]
fn the_migrator_requires_its_password() {
    for password in ["", "  "] {
        let error = migrator(&env(&[
            ("PGPASSWORD", password),
            ("PGHOST", "/run/pg"),
            ("PGSSLMODE", "disable"),
        ]))
        .expect_err("missing password");
        assert_matches!(error, ConnectionError::PasswordRequired);
        assert_eq!(
            error.to_string(),
            "PGPASSWORD (HOLOLIVE_MIGRATOR_PASSWORD) is required"
        );
    }
}

#[test]
fn deployment_defaults_reach_the_socket_with_one_connection() {
    let (config, options) = migrator(&env(&[
        SOCKET[0],
        SOCKET[1],
        ("PGSSLMODE", " DISABLE "),
        ("PGAPPNAME", "hololive-db-migrate"),
    ]))
    .expect("socket config");
    assert_eq!(
        config.endpoint,
        Endpoint::Socket {
            directory: "/var/run/postgresql".into(),
            port: 5432
        }
    );
    assert_eq!(config.tls, Tls::Disable);
    assert_eq!(config.user, "hololive_migrator");
    assert_eq!(config.database, "hololive");
    assert_eq!(options.pool.max_conns, 1);
    assert_eq!(options.startup_ping_timeout, Duration::from_secs(5));
    let expected = hololive_db::postgres::RuntimeParams::default()
        .set("application_name", "hololive-db-migrate")
        .expect("params");
    assert_eq!(options.runtime_params, expected);
}

#[test]
fn privileged_transport_needs_a_socket_or_verified_tls() {
    let cases = [
        ("/var/run/postgresql", "disable", None),
        ("postgres", "verify-full", None),
        (
            "postgres",
            "disable",
            Some("network PGHOST requires PGSSLMODE=verify-full"),
        ),
        (
            "localhost",
            "require",
            Some("network PGHOST requires PGSSLMODE=verify-full"),
        ),
        (
            "postgres",
            "",
            Some("network PGHOST requires PGSSLMODE=verify-full"),
        ),
        (
            "/var/run/postgresql",
            "verify-full",
            Some("unix socket PGHOST requires PGSSLMODE=disable"),
        ),
        (
            "/var/run/postgresql,postgres",
            "disable",
            Some("PGHOST must name a single host"),
        ),
    ];
    for (host, mode, rejection) in cases {
        let outcome = migrator(&env(&[
            SOCKET[0],
            ("PGHOST", host),
            ("PGSSLMODE", mode),
            ("PGSSLROOTCERT", "/deployment/postgres-ca.pem"),
        ]));
        match rejection {
            None => assert!(outcome.is_ok(), "{host} {mode}"),
            Some(message) => {
                let error = outcome.expect_err(host).to_string();
                assert_eq!(error, message, "{host} {mode}");
                assert!(!error.contains("sentinel"));
            }
        }
    }
}

#[test]
fn verified_tls_keeps_the_deployment_root_certificate() {
    let (config, _) = migrator(&env(&[
        SOCKET[0],
        ("PGHOST", "postgres"),
        ("PGSSLMODE", "verify-full"),
        ("PGSSLROOTCERT", "/deployment/postgres-ca.pem"),
    ]))
    .expect("tls config");
    assert_eq!(
        config.tls,
        Tls::VerifyFull {
            root_cert: "/deployment/postgres-ca.pem".into()
        }
    );
    let missing = migrator(&env(&[
        SOCKET[0],
        ("PGHOST", "postgres"),
        ("PGSSLMODE", "verify-full"),
    ]));
    assert_matches!(
        missing,
        Err(ConnectionError::Config(ConfigError::RootCertRequired))
    );
}

#[test]
fn libpq_environment_is_honoured_or_refused() {
    let (_, options) = migrator(&env(&[
        SOCKET[0],
        SOCKET[1],
        SOCKET[2],
        (
            "PGOPTIONS",
            "-c default_transaction_read_only=on -c search_path=decoy,public",
        ),
        ("PGCONNECT_TIMEOUT", "9"),
        ("PGTZ", "UTC"),
        ("PGPORT", "6543"),
    ]))
    .expect("libpq settings");
    let expected = hololive_db::postgres::RuntimeParams::default()
        .set("default_transaction_read_only", "on")
        .and_then(|params| params.set("search_path", "decoy,public"))
        .and_then(|params| params.set("timezone", "UTC"))
        .expect("params");
    assert_eq!(options.runtime_params, expected);
    assert_eq!(options.startup_ping_timeout, Duration::from_secs(9));
    for (key, value) in [
        ("PGSERVICE", "x"),
        ("PGSSLCERT", "/c"),
        ("PGREQUIREAUTH", "scram-sha-256"),
    ] {
        let error =
            migrator(&env(&[SOCKET[0], SOCKET[1], SOCKET[2], (key, value)])).expect_err(key);
        assert_eq!(
            error.to_string(),
            format!("{key} is not supported by db-migrate")
        );
    }
    for (key, value) in [
        ("PGPORT", "0"),
        ("PGPORT", " 5432"),
        ("PGPORT", "70000"),
        ("PGCONNECT_TIMEOUT", "-1"),
    ] {
        assert!(
            migrator(&env(&[SOCKET[0], SOCKET[1], SOCKET[2], (key, value)])).is_err(),
            "{key}={value}"
        );
    }
}

#[test]
fn the_admin_session_hides_credentials_from_server_logs() {
    let (config, options) = admin(
        &env(&[SOCKET[1], SOCKET[2], ("PGAPPNAME", "ignored")]),
        Login {
            user: "postgres_admin".to_owned(),
            password: Secret::new("admin-sentinel"),
            database: "hololive".to_owned(),
        },
    )
    .expect("admin config");
    assert_eq!(config.user, "postgres_admin");
    let rendered = format!("{:?}", options.runtime_params);
    for setting in [
        "log_statement",
        "track_activities",
        "pg_stat_statements.track",
        "hololive-login-role-bootstrap",
    ] {
        assert!(rendered.contains(setting), "{setting}");
    }
    assert!(!rendered.contains("ignored"));
    assert!(!format!("{config:?}").contains("admin-sentinel"));
}
