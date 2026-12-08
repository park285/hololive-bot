mod api_settings;
mod cache;
mod golden;

use envutil::Env;

use crate::secret::Secret;
use crate::settings::{LogLevel, LoggingSettings, PostgresSettings};

fn env(vars: &[(&str, &str)]) -> Env {
    Env::from_pairs(vars.iter().copied())
}

#[test]
fn postgres_defaults_follow_the_go_loader() {
    let settings = PostgresSettings::from_env(&env(&[
        ("POSTGRES_SSLMODE", ""),
        ("POSTGRES_SSLROOTCERT", " /run/postgresql/root.crt "),
    ]))
    .expect("defaults");
    assert_eq!(
        settings,
        PostgresSettings {
            host: "postgres".to_owned(),
            port: 5432,
            socket_path: String::new(),
            user: "hololive_runtime".to_owned(),
            password: Secret::new(""),
            database: "hololive".to_owned(),
            ssl_mode: "verify-full".to_owned(),
            ssl_root_cert: "/run/postgresql/root.crt".to_owned(),
            query_exec_mode: "cache_statement".to_owned(),
            pool_min_conns: 2,
            pool_max_conns: 8,
        }
    );
}

#[test]
fn postgres_password_is_read_without_trimming() {
    let settings =
        PostgresSettings::endpoint_from_env(&env(&[("POSTGRES_PASSWORD", " padded-fixture ")]))
            .expect("settings");
    assert_eq!(settings.password, Secret::new(" padded-fixture "));
}

#[test]
fn pool_syntax_belongs_to_the_pool_loader() {
    let vars = env(&[
        ("POSTGRES_POOL_MAX_CONNS", "invalid"),
        ("POSTGRES_POOL_MIN_CONNS", "invalid"),
    ]);
    assert!(PostgresSettings::endpoint_from_env(&vars).is_ok());
    let error = PostgresSettings::from_env(&vars).expect_err("malformed pool input");
    assert_eq!(
        error.to_string(),
        "load postgres pool config: envutil: invalid int env POSTGRES_POOL_MIN_CONNS (invalid syntax)\nenvutil: invalid int env POSTGRES_POOL_MAX_CONNS (invalid syntax)"
    );
}

#[test]
fn every_invalid_key_is_reported_without_its_value() {
    let error = PostgresSettings::endpoint_from_env(&env(&[
        ("POSTGRES_PORT", "s3cr3t-value"),
        ("POSTGRES_PASSWORD", "unused"),
    ]))
    .expect_err("invalid port");
    let message = error.to_string();
    assert!(message.starts_with("load postgres config: "));
    assert!(message.contains("POSTGRES_PORT"));
    assert!(!message.contains("s3cr3t-value"));
}

#[test]
fn logging_defaults_follow_the_go_loader() {
    let settings = LoggingSettings::from_env(&env(&[])).expect("defaults");
    assert_eq!(
        settings,
        LoggingSettings {
            level: LogLevel::Info,
            dir: String::new(),
            max_size_mb: 5,
            max_backups: 5,
            max_age_days: 30,
            compress: true,
        }
    );
}

#[test]
fn log_level_accepts_known_names_and_rejects_typos() {
    for (text, level) in [
        ("DEBUG", LogLevel::Debug),
        (" warning ", LogLevel::Warn),
        ("error", LogLevel::Error),
        ("", LogLevel::Info),
    ] {
        let settings = LoggingSettings::from_env(&env(&[("LOG_LEVEL", text)])).expect(text);
        assert_eq!(settings.level, level, "{text:?}");
    }
    let error = LoggingSettings::from_env(&env(&[("LOG_LEVEL", "infoo")])).expect_err("typo");
    assert_eq!(
        error.to_string(),
        "load logging config: envutil: unsupported env LOG_LEVEL value \"infoo\""
    );
}

#[test]
fn logging_errors_name_every_invalid_key() {
    let error = LoggingSettings::from_env(&env(&[
        ("LOG_MAX_SIZE_MB", "big"),
        ("LOG_MAX_AGE_DAYS", "1.5"),
        ("LOG_COMPRESS", "maybe"),
    ]))
    .expect_err("malformed logging input");
    assert_eq!(
        error.to_string(),
        "load logging config: envutil: invalid int env LOG_MAX_SIZE_MB (invalid syntax)\nenvutil: invalid int env LOG_MAX_AGE_DAYS (invalid syntax)\nenvutil: invalid bool env LOG_COMPRESS (invalid syntax)"
    );
}
