use std::path::Path;
use std::time::Duration;

use envutil::Env;
use hololive_shared::failure::render;
use hololive_shared::secret::Secret;
use hololive_shared::settings::{LoggingSettings, PostgresSettings, ServerSettings};
use tempfile::TempDir;
use workercontract::{LoadedProfile, PROFILE_FILE_ENV};

use super::{
    Config, Ownership, Provider, RuntimeConfig, WORKER_COLLECTION, decode_profile, load_profile,
};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/config/testdata/stack-worker-profile-collector.json"
);
type Mutation = fn(&mut Config);
type RuntimeMutation = fn(&mut RuntimeConfig);

const INSTANCE_C: &str = "collector-c";
const SECRET: &str = "/run/hololive-bot/event-grade/secret.json";
const X_COOKIES: &str = "/run/hololive-bot/x-timeline/cookies.json";

fn base_vars() -> Vec<(String, String)> {
    [
        ("APP_ENV", "development"),
        ("API_SECRET_KEY", "dummy-admin-secret"),
        ("METRICS_API_KEY", "dummy-metrics-secret"),
        ("HOLOLIVE_HTTP_TRANSPORTS", "h3"),
        (
            "HOLOLIVE_H3_CERT_FILE",
            "/run/hololive-bot/certs/hololive-h3.crt",
        ),
        (
            "HOLOLIVE_H3_KEY_FILE",
            "/run/hololive-bot/certs/hololive-h3.key",
        ),
        ("POSTGRES_USER", "hololive_collector_c"),
        ("COLLECTOR_INSTANCE_ID", INSTANCE_C),
        ("COLLECTOR_RUNTIME_ALLOWED", "true"),
        (PROFILE_FILE_ENV, FIXTURE),
        ("HOLODEX_API_KEY", "dummy-holodex"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .collect()
}

fn env_with(overrides: &[(&str, &str)]) -> Env {
    let mut vars = base_vars();
    for (key, value) in overrides {
        vars.retain(|(existing, _)| existing != key);
        vars.push(((*key).to_owned(), (*value).to_owned()));
    }
    Env::from_pairs(vars)
}

pub fn fixture_config() -> Config {
    let (_, policy) = load_profile(&env_with(&[])).expect("profile fixture");
    let limits = super::EnvLimits::from_env(&Env::from_pairs::<&str, &str>([])).expect("limits");
    Config {
        instance_id: INSTANCE_C.to_owned(),
        policy,
        limits,
    }
}

pub fn fixture_profile() -> LoadedProfile {
    load_profile(&env_with(&[])).expect("profile fixture").0
}

pub fn profile_with(dir: &TempDir, old: &str, replacement: &str) -> LoadedProfile {
    let path = mutated_profile(dir, old, replacement);
    load_profile(&env_with(&[(PROFILE_FILE_ENV, &path)]))
        .expect("mutated profile")
        .0
}

fn mutated_profile(dir: &TempDir, old: &str, replacement: &str) -> String {
    let raw = std::fs::read_to_string(FIXTURE).expect("fixture");
    assert!(raw.contains(old), "fixture lacks {old}");
    let path = dir.path().join("profile.json");
    std::fs::write(&path, raw.replacen(old, replacement, 1)).expect("write profile");
    path.to_string_lossy().into_owned()
}

pub fn production(dir: &Path) -> RuntimeConfig {
    let cert = dir.join("postgres-ca.pem");
    std::fs::write(&cert, "test-ca\n").expect("ca");
    let env = env_with(&[]);
    let (profile, _) = load_profile(&env).expect("profile");
    RuntimeConfig {
        environment: "production".to_owned(),
        server: ServerSettings {
            port: 30025,
            api_key: Secret::new("test-metrics-key"),
            http_transports: vec!["h3".to_owned()],
            h3_addr: ":30025".to_owned(),
            h3_cert_file: "/run/hololive-bot/certs/hololive-h3.crt".to_owned(),
            h3_key_file: "/run/hololive-bot/certs/hololive-h3.key".to_owned(),
            short_link_addr: String::new(),
            metrics_addr: String::new(),
        },
        logging: LoggingSettings::from_env(&env).expect("logging"),
        postgres: PostgresSettings {
            user: "hololive_collector_c".to_owned(),
            password: Secret::new("x"),
            ssl_mode: "verify-full".to_owned(),
            ssl_root_cert: cert.to_string_lossy().into_owned(),
            pool_min_conns: 0,
            pool_max_conns: 2,
            ..PostgresSettings::endpoint_from_env(&env).expect("postgres")
        },
        ownership: Ownership {
            runtime_allowed: true,
            notification_egress_role: "off".to_owned(),
            notification_scheduler_role: String::new(),
        },
        profile,
        collector: fixture_config(),
        holodex: Provider {
            base_url: hololive_shared::settings::HOLODEX_DEFAULT_BASE_URL.to_owned(),
            api_key: Secret::new("x"),
            timeout: hololive_shared::settings::HOLODEX_DEFAULT_TIMEOUT,
        },
        official_schedule: Provider {
            base_url: hololive_shared::settings::OFFICIAL_SCHEDULE_DEFAULT_BASE_URL.to_owned(),
            api_key: Secret::default(),
            timeout: hololive_shared::settings::OFFICIAL_SCHEDULE_DEFAULT_TIMEOUT,
        },
    }
}

#[test]
fn the_loader_reads_a_collector_without_cache_iris_or_admin_settings() {
    let leftovers = [
        ("CACHE_HOST", "valkey-cache"),
        ("CACHE_PASSWORD", "leftover-cache-fixture"),
        ("IRIS_BOT_TOKEN", "accidental-egress-fixture"),
        ("IRIS_BASE_URL", "http://iris.invalid"),
        ("API_SECRET_KEY", "admin-only-key"),
        ("METRICS_API_KEY", "collector-metrics-key"),
    ];
    let config = RuntimeConfig::load(&env_with(&leftovers)).expect("load");
    assert_eq!(config.postgres.user, "hololive_collector_c");
    assert_eq!(config.collector.instance_id, INSTANCE_C);
    assert_eq!(config.server.api_key.expose(), "collector-metrics-key");
    assert!(
        config.profile.profile().workers[WORKER_COLLECTION]
            .executor
            .enabled
    );
}

#[test]
fn malformed_environment_values_name_their_key() {
    for (key, value) in [
        ("HOLODEX_TIMEOUT_SECONDS", "25s"),
        ("OFFICIAL_SCHEDULE_TIMEOUT_SECONDS", "15s"),
        ("SERVER_PORT", "invalid"),
        ("LOG_MAX_BACKUPS", "five"),
        ("LOG_COMPRESS", "maybe"),
        ("POSTGRES_POOL_MAX_CONNS", "eight"),
        ("COLLECTOR_RUNTIME_ALLOWED", "yes please"),
        ("COLLECTOR_MAX_PAGES", "0"),
        ("COLLECTOR_READINESS_TIMEOUT_SECONDS", " "),
    ] {
        let error = RuntimeConfig::load(&env_with(&[(key, value)])).expect_err(key);
        assert!(
            render(&error).contains(key),
            "{key}={value:?}: {}",
            render(&error)
        );
    }
}

#[test]
fn environment_overrides_reach_the_collector_limits() {
    let env = env_with(&[
        ("COLLECTOR_READINESS_TIMEOUT_SECONDS", "3"),
        ("COLLECTOR_HELPER_HEALTH_TIMEOUT_SECONDS", "1"),
        ("COLLECTOR_YOUTUBEJS_REQUEST_TIMEOUT_SECONDS", "40"),
        ("COLLECTOR_YOUTUBEJS_STARTUP_TIMEOUT_SECONDS", "41"),
        ("COLLECTOR_YOUTUBEJS_SHUTDOWN_TIMEOUT_SECONDS", "4"),
        ("COLLECTOR_MAX_PAGES", "3"),
        ("COLLECTOR_MAX_SUCCESS_RESPONSE_BYTES", "65536"),
        ("COLLECTOR_REQUEST_INTERVAL_SECONDS", "5"),
        ("YOUTUBEJS_NODE", " /usr/bin/node "),
    ]);
    let limits = super::EnvLimits::from_env(&env).expect("limits");
    let seconds = [
        limits.readiness_timeout,
        limits.helper_health_timeout,
        limits.youtubejs_request_timeout,
        limits.youtubejs_startup_timeout,
        limits.youtubejs_shutdown_timeout,
        limits.request_interval,
    ]
    .map(|value| value.as_secs());
    assert_eq!(seconds, [3, 1, 40, 41, 4, 5]);
    assert_eq!(
        (limits.max_pages, limits.max_success_response_bytes),
        (3, 65536)
    );
    assert_eq!(limits.youtubejs_node_path, "/usr/bin/node");
}

#[test]
fn the_profile_supplies_every_worker_policy_value() {
    let dir = TempDir::new().expect("dir");
    let path = mutated_profile(
        &dir,
        r#""milliseconds": 3600000"#,
        r#""milliseconds": 90000"#,
    );
    let config = RuntimeConfig::load(&env_with(&[(PROFILE_FILE_ENV, &path)])).expect("load");
    let policy = &config.collector.policy;
    assert_eq!(policy.queue_max_age, Duration::from_secs(90));
    assert_eq!(policy.total_workers, 4);
    assert_eq!(policy.queue_capacity, policy.total_workers * 4);
    assert_eq!(policy.lease_ttl, Duration::from_mins(1));
    assert_eq!(policy.release_jitter_min, Duration::from_millis(100));
    assert!(!policy.event_grade_enabled);
}

#[test]
fn the_profile_rejects_unknown_settings_and_invalid_budgets() {
    let cases = [
        (
            r#""youtubejs_max_inflight": 4"#,
            r#""youtubejs_max_inflight": 4, "unknown_setting": 1"#,
            "unknown",
        ),
        (
            r#""lease_ttl_ms": 60000"#,
            r#""lease_ttl_ms": 3600000"#,
            "lease_ttl_ms must be between 1000 and 1800000",
        ),
        (
            r#""db_timeout_ms": 5000"#,
            r#""db_timeout_ms": 120000"#,
            "collection.settings.db_timeout_ms must be between 100ms and 1m0s",
        ),
        (
            r#""acquisition_cadence_ms": 1000"#,
            r#""acquisition_cadence_ms": 120000"#,
            "acquisition_cadence_ms must be between 100 and 60000",
        ),
        (
            r#""acquisition_batch": 16"#,
            r#""acquisition_batch": 17"#,
            "acquisition batch must fit queue capacity",
        ),
        (
            r#""mode": "bounded", "items": 16"#,
            r#""mode": "unbounded", "items": null"#,
            "capacity mode mismatch",
        ),
    ];
    for (old, replacement, want) in cases {
        let dir = TempDir::new().expect("dir");
        let path = mutated_profile(&dir, old, replacement);
        let error = load_profile(&env_with(&[(PROFILE_FILE_ENV, &path)])).expect_err(want);
        assert!(render(&error).contains(want), "{want}: {}", render(&error));
    }
    for value in ["0", "-1", "null", "NaN", "1e309", "9223372036854775807"] {
        let dir = TempDir::new().expect("dir");
        let path = mutated_profile(
            &dir,
            r#""collection_overhead_ms": 5000"#,
            &format!(r#""collection_overhead_ms": {value}"#),
        );
        assert!(
            load_profile(&env_with(&[(PROFILE_FILE_ENV, &path)])).is_err(),
            "{value}"
        );
    }
}

#[test]
fn the_fixture_profile_is_valid_with_environment_defaults() {
    fixture_config().validate().expect("valid");
    let env = env_with(&[]);
    let (loaded, policy) = load_profile(&env).expect("profile");
    assert_eq!(decode_profile(&loaded).expect("decode"), policy);
}

#[test]
fn invalid_collector_budgets_fail_closed() {
    let mutations: [Mutation; 12] = [
        |c| c.policy.total_workers = 0,
        |c| c.policy.holodex_max_inflight = c.policy.total_workers + 1,
        |c| c.limits.max_pages = 101,
        |c| c.limits.max_success_response_bytes = (1 << 20) + 1,
        |c| c.policy.renew_interval = Duration::from_secs(55),
        |c| c.policy.db_timeout = Duration::from_millis(50),
        |c| {
            c.policy.retry_min = Duration::from_mins(1);
            c.policy.retry_max = Duration::from_secs(30);
        },
        |c| {
            c.policy.release_jitter_min = Duration::from_secs(1);
            c.policy.release_jitter_max = Duration::from_millis(100);
        },
        |c| c.limits.request_interval = Duration::from_millis(500),
        |c| c.policy.queue_max_age = Duration::ZERO,
        |c| c.policy.queue_capacity = c.policy.total_workers - 1,
        |c| c.limits.max_target_roster_rows = 100_001,
    ];
    for (index, mutate) in mutations.iter().enumerate() {
        let mut config = fixture_config();
        mutate(&mut config);
        assert!(config.validate().is_err(), "mutation {index}");
    }
}

#[test]
fn phase_timeout_errors_name_their_field() {
    let cases: [(Mutation, &str); 9] = [
        (
            |c| c.policy.cleanup_timeout = Duration::from_mins(2),
            "collection.settings.cleanup_timeout_ms must be between 100ms and 1m0s",
        ),
        (
            |c| c.policy.provider_admission_timeout = Duration::from_millis(1),
            "collection.settings.provider_admission_timeout_ms must be between 100ms and 10m0s",
        ),
        (
            |c| c.policy.collection_overhead = Duration::ZERO,
            "collection.settings.collection_overhead_ms must be positive",
        ),
        (
            |c| c.policy.publish_timeout = Duration::from_mins(6),
            "collection.settings.publish_timeout_ms must be between 100ms and 5m0s",
        ),
        (
            |c| c.limits.readiness_timeout = Duration::from_secs(11),
            "COLLECTOR_READINESS_TIMEOUT_SECONDS must be between 100ms and 10s",
        ),
        (
            |c| c.limits.helper_health_timeout = c.limits.readiness_timeout,
            "COLLECTOR_HELPER_HEALTH_TIMEOUT_SECONDS must be at least 100ms and less than COLLECTOR_READINESS_TIMEOUT_SECONDS (2s)",
        ),
        (
            |c| c.limits.youtubejs_request_timeout = Duration::from_mins(11),
            "COLLECTOR_YOUTUBEJS_REQUEST_TIMEOUT_SECONDS must be positive and at most 10m0s",
        ),
        (
            |c| c.limits.youtubejs_startup_timeout = Duration::ZERO,
            "COLLECTOR_YOUTUBEJS_STARTUP_TIMEOUT_SECONDS must be positive",
        ),
        (
            |c| c.limits.youtubejs_shutdown_timeout = Duration::from_hours(1),
            "COLLECTOR_YOUTUBEJS_SHUTDOWN_TIMEOUT_SECONDS must be positive and at most 10m0s",
        ),
    ];
    for (mutate, want) in cases {
        let mut config = fixture_config();
        mutate(&mut config);
        let error = config.validate().expect_err(want);
        assert!(render(&error).contains(want), "{want}: {}", render(&error));
    }
}

#[test]
fn only_known_instance_ids_are_accepted() {
    for id in [
        "",
        "Collector-C",
        "collector_c",
        &"a".repeat(65),
        "-collector",
        "collector-e",
    ] {
        let mut config = fixture_config();
        config.instance_id = id.to_owned();
        assert!(config.validate().is_err(), "{id}");
    }
}

#[test]
fn event_grade_collection_is_reserved_for_collector_c() {
    let cases = [
        (INSTANCE_C, true, SECRET, true),
        ("collector-b", false, "", true),
        ("collector-b", true, SECRET, false),
        ("collector-d", false, SECRET, false),
        (INSTANCE_C, false, SECRET, false),
        (INSTANCE_C, true, "secret.json", false),
        (INSTANCE_C, true, "", false),
    ];
    for (instance, enabled, secret, ok) in cases {
        let mut config = fixture_config();
        config.instance_id = instance.to_owned();
        config.policy.event_grade_enabled = enabled;
        config.limits.event_grade_secret_file = secret.to_owned();
        assert_eq!(
            config.validate().is_ok(),
            ok,
            "{instance} {enabled} {secret:?}"
        );
    }
}

#[test]
fn any_collector_may_collect_x_timelines_from_an_absolute_secret_path() {
    let cases = [
        (INSTANCE_C, X_COOKIES, true),
        (INSTANCE_C, "", true),
        ("collector-a", X_COOKIES, true),
        ("collector-d", X_COOKIES, true),
        ("collector-a", "cookies.json", false),
        (INSTANCE_C, "cookies.json", false),
    ];
    for (instance, secret, ok) in cases {
        let mut config = fixture_config();
        config.instance_id = instance.to_owned();
        config.limits.x_timeline_secret_file = secret.to_owned();
        assert_eq!(config.validate().is_ok(), ok, "{instance} {secret:?}");
    }
}

fn assert_rejections(cases: &[(RuntimeMutation, &str)]) {
    let dir = TempDir::new().expect("dir");
    production(dir.path())
        .validate()
        .expect("complete production config");
    for (mutate, want) in cases {
        let mut config = production(dir.path());
        mutate(&mut config);
        let error = config.validate().expect_err(want);
        assert!(render(&error).contains(want), "{want}: {}", render(&error));
    }
}

#[test]
fn production_validation_names_the_broken_ownership_or_server_setting() {
    let cases: [(RuntimeMutation, &str); 8] = [
        (
            |c| c.ownership.runtime_allowed = false,
            "COLLECTOR_RUNTIME_ALLOWED",
        ),
        (
            |c| c.ownership.notification_egress_role = String::new(),
            "NOTIFICATION_EGRESS_ROLE",
        ),
        (
            |c| c.ownership.notification_scheduler_role = "worker".to_owned(),
            "NOTIFICATION_SCHEDULER_ROLE",
        ),
        (
            |c| c.collector.instance_id = String::new(),
            "COLLECTOR_INSTANCE_ID",
        ),
        (|c| c.server.port = 0, "SERVER_PORT"),
        (|c| c.server.port = 65_536, "SERVER_PORT"),
        (|c| c.server.api_key = Secret::default(), "METRICS_API_KEY"),
        (
            |c| c.server.h3_cert_file = String::new(),
            "HOLOLIVE_H3_CERT_FILE",
        ),
    ];
    assert_rejections(&cases);
}

#[test]
fn production_validation_names_the_broken_dependency_setting() {
    let cases: [(RuntimeMutation, &str); 12] = [
        (
            |c| c.postgres.user = "hololive_runtime".to_owned(),
            "POSTGRES_USER=hololive_collector_c",
        ),
        (
            |c| c.postgres.password = Secret::new(" "),
            "POSTGRES_PASSWORD",
        ),
        (
            |c| c.postgres.ssl_mode = "require".to_owned(),
            "POSTGRES_SSLMODE",
        ),
        (
            |c| c.postgres.ssl_root_cert = String::new(),
            "POSTGRES_SSLROOTCERT",
        ),
        (
            |c| c.postgres.ssl_root_cert = "/nonexistent/missing-ca.pem".to_owned(),
            "POSTGRES_SSLROOTCERT is not readable",
        ),
        (|c| c.postgres.pool_max_conns = 1, "POSTGRES_POOL_MAX_CONNS"),
        (|c| c.holodex.api_key = Secret::default(), "HOLODEX_API_KEY"),
        (
            |c| c.holodex.timeout = Duration::ZERO,
            "HOLODEX_TIMEOUT_SECONDS must be positive",
        ),
        (
            |c| c.official_schedule.base_url = "http://schedule.example".to_owned(),
            "OFFICIAL_SCHEDULE_BASE_URL",
        ),
        (
            |c| c.official_schedule.timeout = Duration::ZERO,
            "OFFICIAL_SCHEDULE_TIMEOUT_SECONDS must be positive",
        ),
        (
            |c| c.collector.policy.renew_interval = Duration::from_secs(59),
            "renew timing",
        ),
        (
            |c| c.collector.policy.acquisition_batch = 0,
            "acquisition_batch",
        ),
    ];
    assert_rejections(&cases);
}

#[test]
fn the_idle_zero_pool_policy_is_kept() {
    let dir = TempDir::new().expect("dir");
    let config = production(dir.path());
    config.validate().expect("valid");
    assert_eq!(config.postgres.pool_min_conns, 0);
}

#[test]
fn production_unix_socket_postgres_needs_no_tls_root_cert() {
    let dir = TempDir::new().expect("dir");
    let mut config = production(dir.path());
    config.postgres.socket_path = dir.path().to_string_lossy().into_owned();
    config.postgres.ssl_mode = "disable".to_owned();
    config.postgres.ssl_root_cert = String::new();
    config.validate().expect("socket endpoint without TLS");
}
