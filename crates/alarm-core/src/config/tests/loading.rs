use hololive_shared::secret::Secret;
use hololive_shared::settings::CacheSettings;

use iris_client::TransportKind;
use std::path::Path;
use std::time::Duration;

use super::super::{Celebration, DispatchRetention, SHORT_LINK_ORIGIN, XSpaces};
use super::{MISSING_SETTINGS_DIR, Overrides, assert_rejections, env_with, load};

const LOAD_FAILURES: &[(Overrides<'_>, &str)] = &[
    (
        &[("ALARM_DISPATCH_RETENTION_LIMIT", "0")],
        "ALARM_DISPATCH_RETENTION_LIMIT must be positive",
    ),
    (
        &[("ALARM_DISPATCH_RETENTION_SENT_DAYS", " ")],
        "ALARM_DISPATCH_RETENTION_SENT_DAYS must be a positive integer",
    ),
    (
        &[("ALARM_DISPATCH_RETENTION_INTERVAL_MS", "0")],
        "ALARM_DISPATCH_RETENTION_INTERVAL_MS must be positive",
    ),
    (
        &[("ALARM_DISPATCH_RETENTION_ENABLED", "maybe")],
        "ALARM_DISPATCH_RETENTION_ENABLED",
    ),
    (
        &[("ALARM_DISPATCH_MAX_DELIVERIES_PER_BATCH", "-1")],
        "ALARM_DISPATCH_MAX_DELIVERIES_PER_BATCH must be positive",
    ),
    (
        &[("ALARM_DISPATCH_MAX_DELIVERIES_PER_BATCH", "1001")],
        "ALARM_DISPATCH_MAX_DELIVERIES_PER_BATCH must be at most 1000",
    ),
    (
        &[
            ("CELEBRATION_RUNNER_ENABLED", "true"),
            ("CELEBRATION_CHECK_HOUR_KST", "24"),
        ],
        "CELEBRATION_CHECK_HOUR_KST must be an hour between 0 and 23",
    ),
    (
        &[
            ("CELEBRATION_RUNNER_ENABLED", "true"),
            ("CELEBRATION_CHECK_HOUR_KST", ""),
        ],
        "CELEBRATION_CHECK_HOUR_KST must be an hour between 0 and 23",
    ),
    (
        &[
            ("CELEBRATION_RUNNER_ENABLED", "true"),
            ("CELEBRATION_CHECK_HOUR_KST", "-1"),
        ],
        "CELEBRATION_CHECK_HOUR_KST must be an hour between 0 and 23",
    ),
    (
        &[
            ("CELEBRATION_RUNNER_ENABLED", "true"),
            ("CELEBRATION_CHECK_HOUR_KST", "noon"),
        ],
        "read hour env",
    ),
    (
        &[("X_SPACES_CONFIG_FILE", "/etc/hololive/x-spaces.json")],
        "X_SPACES_CONFIG_FILE requires X_SPACES_KEY_FILE",
    ),
    (
        &[
            ("X_SPACES_CONFIG_FILE", "x-spaces.json"),
            ("X_SPACES_KEY_FILE", "/k"),
        ],
        "X_SPACES_CONFIG_FILE must be an absolute path",
    ),
    (
        &[("ALARM_SHORT_LINK_BASE_URL", "https://evil.example")],
        "ALARM_SHORT_LINK_BASE_URL must be https://short.holoshi.com when enabled",
    ),
    (
        &[("ALARM_SHORT_LINK_BASE_URL", "https://short.holoshi.com//")],
        "ALARM_SHORT_LINK_BASE_URL must be",
    ),
    (
        &[("ALARM_SHORT_LINK_BASE_URL", "http://short.holoshi.com")],
        "ALARM_SHORT_LINK_BASE_URL must be",
    ),
    (&[("IRIS_TRANSPORT", "quic")], "IRIS_TRANSPORT"),
    (
        &[("IRIS_TRANSPORT", "http1")],
        "alarm-worker replies require h3",
    ),
    (
        &[("HOLODEX_MAX_RETRY_ATTEMPTS", "10")],
        "Holodex.MaxRetryAttempts must be between 0 and 9",
    ),
    (
        &[("HOLODEX_MAX_RETRY_ATTEMPTS", "-1")],
        "Holodex.MaxRetryAttempts must be between 0 and 9",
    ),
    (
        &[("HOLODEX_REQUEST_DELAY_MS", "-1")],
        "Holodex.Concurrency.RequestDelay must be non-negative",
    ),
    (
        &[("HOLODEX_MAX_CONCURRENT_REQUESTS", "0")],
        "Holodex.Concurrency.MaxConcurrentRequests must be positive",
    ),
    (
        &[("HOLODEX_MAX_CONCURRENT_REQUESTS", "-2")],
        "Holodex.Concurrency.MaxConcurrentRequests must be positive",
    ),
    (
        &[("HOLODEX_TIMEOUT_SECONDS", "0")],
        "HOLODEX_TIMEOUT_SECONDS must be positive",
    ),
    (&[("HOLODEX_API_KEY", " ")], "HOLODEX_API_KEY is required"),
    (
        &[("HOLODEX_MAX_CONNS_PER_HOST", "50")],
        "HOLODEX_MAX_CONNS_PER_HOST is not supported by the Rust runtime; unset it",
    ),
    (
        &[("HOLODEX_DISTRIBUTED_RATELIMIT_ENABLED", "maybe")],
        "HOLODEX_DISTRIBUTED_RATELIMIT_ENABLED",
    ),
    (
        &[("HOLODEX_DISTRIBUTED_RATELIMIT_LIMIT", "0")],
        "HOLODEX_DISTRIBUTED_RATELIMIT_LIMIT must be positive",
    ),
    (
        &[("HOLODEX_DISTRIBUTED_RATELIMIT_WINDOW_MS", "0")],
        "HOLODEX_DISTRIBUTED_RATELIMIT_WINDOW_MS must be positive",
    ),
    (&[("CACHE_PORT", "abc")], "CACHE_PORT"),
    (
        &[
            ("CACHE_PASSWORD", "inline"),
            ("CACHE_PASSWORD_FILE", "/run/secret"),
        ],
        "CACHE_PASSWORD and CACHE_PASSWORD_FILE are both set",
    ),
    (
        &[("POSTGRES_USER", "hololive_runtime")],
        "alarm-worker requires POSTGRES_USER=hololive_alarm_worker",
    ),
    (
        &[("POSTGRES_POOL_MAX_CONNS", "1")],
        "POSTGRES_POOL_MAX_CONNS must be at least 2 to reserve alarm control capacity",
    ),
    (
        &[("POSTGRES_POOL_MIN_CONNS", "-1")],
        "POSTGRES_POOL_MIN_CONNS must be nonnegative",
    ),
    (
        &[("POSTGRES_POOL_MIN_CONNS", "9")],
        "POSTGRES_POOL_MIN_CONNS must be nonnegative",
    ),
    (&[("POSTGRES_SSLMODE", "bogus")], "invalid POSTGRES_SSLMODE"),
    (&[("IRIS_BOT_TOKEN", " ")], "IRIS_BOT_TOKEN is required"),
    (
        &[("IRIS_H3_CA_CERT_FILE", " ")],
        "IRIS_H3_CA_CERT_FILE is required for the h3 transport",
    ),
    (
        &[("IRIS_BASE_URL", "")],
        "IRIS_BASE_URL or IRIS_BASE_URL_FILE is required",
    ),
    (
        &[("IRIS_BASE_URL_FILE", "/run/iris/base-url")],
        "IRIS_BASE_URL_FILE requires IRIS_H3_SERVER_NAME or IRIS_BASE_URL_ALLOWED_HOSTS",
    ),
    (
        &[("SERVER_PORT", "0")],
        "SERVER_PORT must be between 1 and 65535",
    ),
    (
        &[("HOLOLIVE_HTTP_TRANSPORTS", "http2")],
        "unsupported HOLOLIVE_HTTP_TRANSPORTS value",
    ),
    (
        &[("NOTIFICATION_EGRESS_ROLE", "boss")],
        "unsupported NOTIFICATION_EGRESS_ROLE=boss",
    ),
    (
        &[("STACK_WORKER_PROFILE_FILE", "/nonexistent/profile.json")],
        "load stack worker profile",
    ),
    (
        &[("CHECK_INTERVAL_SECONDS", "soon")],
        "CHECK_INTERVAL_SECONDS",
    ),
    (&[("CHECK_INTERVAL_SECONDS", "0")], "CHECK_INTERVAL_SECONDS"),
    (
        &[("CHECK_INTERVAL_SECONDS", "-5")],
        "CHECK_INTERVAL_SECONDS",
    ),
];

#[test]
fn each_invalid_setting_fails_the_load_with_its_name() {
    assert_rejections(LOAD_FAILURES, env_with);
}

#[test]
fn cache_and_retention_defaults() {
    let config = load(&[]).expect("default config");
    assert_eq!(
        config.cache,
        CacheSettings {
            host: "localhost".to_owned(),
            port: 6379,
            username: String::new(),
            password: Secret::default(),
            db: 0,
            socket_path: String::new(),
            tls_ca_file: String::new(),
        }
    );
    assert_eq!(
        config.retention,
        DispatchRetention {
            enabled: true,
            interval: Duration::from_hours(1),
            query_timeout: Duration::from_secs(30),
            limit: 1000,
            sent_days: 90,
            dlq_days: 180,
            quarantined_days: 180,
            cancelled_days: 90,
            event_days: 90,
        }
    );
    assert_eq!(config.max_deliveries_per_batch, 1000);
}

#[test]
fn scheduler_defaults() {
    let config = load(&[]).expect("default config");
    assert_eq!(config.scheduler.check_interval, Duration::from_mins(1));
    assert_eq!(config.scheduler.target_minutes.as_slice(), [5, 3, 1]);
    assert_eq!(
        config.scheduler.settings_file,
        Path::new(MISSING_SETTINGS_DIR).join("settings.json")
    );
    assert_eq!(
        (
            config.short_link_origin,
            config.celebration,
            config.x_spaces
        ),
        (None, None, None)
    );
}

#[test]
fn egress_defaults() {
    let config = load(&[]).expect("default config");
    assert_eq!(config.holodex.config, hololive_holodex::Config::default());
    assert_eq!(config.iris.transport, TransportKind::H3);
    assert!(!config.iris.markdown_replies);
    assert_eq!(config.server.port, 30_001);
}

#[test]
fn unknown_settings_are_ignored() {
    load(&[
        ("BOT_PREFIX", "!"),
        ("BOT_SELF_USER", "iris"),
        ("BOT_CALENDAR_ENTRY_CACHE_TTL_SECONDS", "forever"),
        ("BOT_SEE_MORE_FOLD", "maybe"),
        ("IRIS_WEBHOOK_TOKEN", "webhook"),
        ("CELEBRATION_RUNNER_ENABLED", "true"),
        ("CELEBRATION_RUN_INTERVAL_MS", "hourly"),
        ("HOLODEX_ORG_ALL_PARALLELISM", "x"),
        ("SOMETHING_UNRELATED", "1"),
    ])
    .expect("unknown settings are ignored");
}

#[test]
fn explicit_runner_values_are_typed() {
    let config = load(&[
        ("ALARM_DISPATCH_RETENTION_ENABLED", "false"),
        ("ALARM_DISPATCH_RETENTION_LIMIT", "50000"),
        ("ALARM_DISPATCH_RETENTION_EVENT_DAYS", "7"),
        ("ALARM_DISPATCH_MAX_DELIVERIES_PER_BATCH", "25"),
        ("CELEBRATION_RUNNER_ENABLED", "true"),
        ("CELEBRATION_CHECK_HOUR_KST", "9"),
        ("X_SPACES_CONFIG_FILE", "/etc/hololive/x-spaces.json"),
        ("X_SPACES_KEY_FILE", "/run/secrets/x-spaces.key"),
    ])
    .expect("explicit config");
    assert_eq!(
        (
            config.retention.enabled,
            config.retention.limit,
            config.retention.event_days
        ),
        (false, 10_000, 7)
    );
    assert_eq!(config.max_deliveries_per_batch, 25);
    assert_eq!(config.celebration, Some(Celebration { check_hour_kst: 9 }));
    assert_eq!(
        config.x_spaces,
        Some(XSpaces {
            config_file: "/etc/hololive/x-spaces.json".into(),
            key_file: "/run/secrets/x-spaces.key".into(),
        })
    );
}

#[test]
fn explicit_notification_values_are_typed() {
    let config = load(&[
        ("ALARM_SHORT_LINK_BASE_URL", " https://short.holoshi.com/ "),
        ("CHECK_INTERVAL_SECONDS", "30"),
        ("BOT_MARKDOWN_REPLIES", "true"),
    ])
    .expect("explicit config");
    assert_eq!(config.short_link_origin.as_deref(), Some(SHORT_LINK_ORIGIN));
    assert_eq!(config.scheduler.check_interval, Duration::from_secs(30));
    assert!(config.iris.markdown_replies);
}

#[test]
fn holodex_values_reach_the_client_config() {
    let config = load(&[
        ("HOLODEX_TIMEOUT_SECONDS", "40"),
        ("HOLODEX_PER_ATTEMPT_TIMEOUT_SECONDS", "15"),
        ("HOLODEX_MAX_RETRY_ATTEMPTS", "0"),
        ("HOLODEX_MAX_IDLE_CONNS_PER_HOST", "4"),
        ("HOLODEX_IDLE_CONN_TIMEOUT_SECONDS", "0"),
        ("HOLODEX_MAX_CONCURRENT_REQUESTS", "6"),
        ("HOLODEX_REQUEST_DELAY_MS", "0"),
        ("HOLODEX_DISTRIBUTED_RATELIMIT_ENABLED", "false"),
        ("HOLODEX_DISTRIBUTED_RATELIMIT_LIMIT", "7"),
        ("HOLODEX_DISTRIBUTED_RATELIMIT_WINDOW_MS", "1500"),
        ("HOLODEX_DISTRIBUTED_RATELIMIT_KEY_PREFIX", "limits"),
        (
            "HOLODEX_DISTRIBUTED_RATELIMIT_BUCKET_BASE",
            "holodex:shared",
        ),
    ])
    .expect("explicit holodex config");
    let want = hololive_holodex::Config {
        timeout: Duration::from_secs(40),
        per_attempt_timeout: Duration::from_secs(15),
        max_retry_attempts: 0,
        max_idle_conns_per_host: 4,
        idle_conn_timeout: Duration::ZERO,
        max_concurrent_requests: 6,
        request_delay: Duration::ZERO,
        distributed: hololive_holodex::DistributedRateLimit {
            enabled: false,
            limit: 7,
            window: Duration::from_millis(1500),
            key_prefix: "limits".to_owned(),
            bucket_base: "holodex:shared".to_owned(),
        },
        ..hololive_holodex::Config::default()
    };
    assert_eq!(config.holodex.config, want);
    assert_eq!(config.holodex.api_key.expose(), "dummy-holodex");
}

#[test]
fn cache_values_reach_the_cache_settings() {
    let config = load(&[
        ("CACHE_HOST", "valkey"),
        ("CACHE_PORT", "6380"),
        ("CACHE_DB", "2"),
        ("CACHE_USERNAME", "alarm"),
    ])
    .expect("explicit cache config");
    assert_eq!(
        (
            config.cache.host.as_str(),
            config.cache.port,
            config.cache.db
        ),
        ("valkey", 6380, 2)
    );
    assert_eq!(config.cache.username, "alarm");
}
