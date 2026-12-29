use super::super::RuntimeConfig;
use tempfile::TempDir;
use workercontract::PROFILE_FILE_ENV;

use super::{FIXTURE, Overrides, assert_rejections, env_with, production_env, rejection};

const PRODUCTION_FAILURES: &[(Overrides<'_>, &str)] = &[
    (
        &[("API_SECRET_KEY", " ")],
        "API_SECRET_KEY is required in production",
    ),
    (
        &[("NOTIFICATION_EGRESS_ROLE", "producer")],
        "alarm-worker production requires NOTIFICATION_EGRESS_ROLE=owner",
    ),
    (
        &[("NOTIFICATION_EGRESS_ROLE", "")],
        "alarm-worker production requires NOTIFICATION_EGRESS_ROLE=owner",
    ),
    (
        &[("NOTIFICATION_SCHEDULER_ROLE", "")],
        "alarm-worker production requires NOTIFICATION_SCHEDULER_ROLE=worker|off",
    ),
    (
        &[("POSTGRES_SSLMODE", "require")],
        "POSTGRES_SSLMODE=require is not allowed in production",
    ),
    (
        &[
            ("IRIS_BASE_URL_FILE", "/nonexistent/iris/base-url"),
            ("IRIS_H3_SERVER_NAME", "iris.internal"),
        ],
        "read IRIS_BASE_URL_FILE",
    ),
];

#[test]
fn a_complete_production_environment_loads() {
    let config = RuntimeConfig::load(&production_env(&[])).expect("production config");
    assert_eq!(config.environment, "production");
    assert!(config.iris.verify_base_url_file);
    for accepted in [
        &[("NOTIFICATION_SCHEDULER_ROLE", "off")][..],
        &[("NOTIFICATION_SCHEDULER_ROLE", "WORKER")][..],
    ] {
        RuntimeConfig::load(&production_env(accepted)).expect("accepted production variant");
    }
}

#[test]
fn production_rejects_what_development_tolerates() {
    assert_rejections(PRODUCTION_FAILURES, production_env);
    for (overrides, _) in PRODUCTION_FAILURES {
        assert_eq!(rejection(&env_with(overrides)), "accepted", "{overrides:?}");
    }
}

#[test]
fn an_unset_app_env_means_production() {
    let env = env_with(&[]);
    let without_env = envutil::Env::from_pairs(
        super::base_vars()
            .into_iter()
            .filter(|(name, _)| name != "APP_ENV"),
    );
    assert_eq!(rejection(&env), "accepted");
    assert!(rejection(&without_env).contains("API_SECRET_KEY is required in production"));
}

#[test]
fn production_load_rejects_a_disabled_executor() {
    let raw = std::fs::read_to_string(FIXTURE).expect("fixture");
    let old = "\"enabled\": true,\n        \"configured_workers\": 4";
    assert!(raw.contains(old), "fixture lacks the youtube executor");
    let dir = TempDir::new().expect("dir");
    let path = dir.path().join("profile.json");
    let disabled = "\"enabled\": false,\n        \"configured_workers\": 4";
    std::fs::write(&path, raw.replacen(old, disabled, 1)).expect("write profile");
    let path = path.to_string_lossy().into_owned();
    let overrides = [(PROFILE_FILE_ENV, path.as_str())];
    assert_eq!(rejection(&env_with(&overrides)), "accepted");
    assert!(
        rejection(&production_env(&overrides))
            .contains("alarm-worker production requires youtube_delivery executor.enabled=true")
    );
}
