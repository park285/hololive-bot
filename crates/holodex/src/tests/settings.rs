use std::time::Duration;

use envutil::Env;

use crate::{Config, Settings};

fn load(pairs: &[(&str, &str)]) -> Result<Settings, String> {
    let env = Env::from_pairs(
        std::iter::once(("HOLODEX_API_KEY", "fixture")).chain(pairs.iter().copied()),
    );
    Settings::from_env(&env)
        .and_then(|settings| settings.validate().map(|()| settings))
        .map_err(|error| error.to_string())
}

#[test]
fn unset_variables_load_the_client_defaults() {
    assert_eq!(load(&[]).expect("defaults").config, Config::default());
}

#[test]
fn explicit_values_reach_the_client_config() {
    let loaded = load(&[
        ("HOLODEX_API_KEY", " primary-key "),
        ("HOLODEX_TIMEOUT_SECONDS", "45"),
        ("HOLODEX_MAX_RETRY_ATTEMPTS", "9"),
        ("HOLODEX_MAX_CONCURRENT_REQUESTS", "4"),
        (
            "HOLODEX_DISTRIBUTED_RATELIMIT_BUCKET_BASE",
            "holodex:shared",
        ),
    ])
    .expect("overrides");
    assert_eq!(loaded.api_key.expose(), "primary-key");
    let mut want = Config {
        timeout: Duration::from_secs(45),
        max_retry_attempts: 9,
        max_concurrent_requests: 4,
        ..Config::default()
    };
    want.distributed.bucket_base = "holodex:shared".to_owned();
    assert_eq!(loaded.config, want);
}

#[test]
fn invalid_values_fail_with_the_variable_name() {
    for (key, value, want) in [
        (
            "HOLODEX_MAX_CONNS_PER_HOST",
            "50",
            "HOLODEX_MAX_CONNS_PER_HOST is not supported by the Rust runtime; unset it",
        ),
        (
            "HOLODEX_TIMEOUT_SECONDS",
            "0",
            "HOLODEX_TIMEOUT_SECONDS must be positive",
        ),
        (
            "HOLODEX_MAX_RETRY_ATTEMPTS",
            "10",
            "Holodex.MaxRetryAttempts must be between 0 and 9",
        ),
        (
            "HOLODEX_DISTRIBUTED_RATELIMIT_ENABLED",
            "maybe",
            "HOLODEX_DISTRIBUTED_RATELIMIT_ENABLED",
        ),
        (
            "HOLODEX_DISTRIBUTED_RATELIMIT_LIMIT",
            "0",
            "HOLODEX_DISTRIBUTED_RATELIMIT_LIMIT must be positive",
        ),
        (
            "HOLODEX_DISTRIBUTED_RATELIMIT_WINDOW_MS",
            "0",
            "HOLODEX_DISTRIBUTED_RATELIMIT_WINDOW_MS must be positive",
        ),
        (
            "HOLODEX_DISTRIBUTED_RATELIMIT_WINDOW_MS",
            "-1",
            "HOLODEX_DISTRIBUTED_RATELIMIT_WINDOW_MS must not be negative",
        ),
    ] {
        let error = load(&[(key, value)]).expect_err(key);
        assert!(error.contains(want), "{key}={value}: {error}");
    }
}

#[test]
fn a_disabled_limit_accepts_a_zero_limit_and_window() {
    let loaded = load(&[
        ("HOLODEX_DISTRIBUTED_RATELIMIT_ENABLED", "false"),
        ("HOLODEX_DISTRIBUTED_RATELIMIT_LIMIT", "0"),
        ("HOLODEX_DISTRIBUTED_RATELIMIT_WINDOW_MS", "0"),
    ])
    .expect("disabled limit");
    assert!(!loaded.config.distributed.enabled);
}
