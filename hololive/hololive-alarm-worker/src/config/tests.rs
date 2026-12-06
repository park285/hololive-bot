mod files;
mod loading;
mod production;
mod profile;

use envutil::Env;
use hololive_shared::failure::{Failure, render};
use workercontract::PROFILE_FILE_ENV;

use super::RuntimeConfig;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/config/testdata/stack-worker-profile-alarm-worker.json"
);
const MISSING_SETTINGS_DIR: &str = "/nonexistent/hololive-alarm-worker-settings";

type Overrides<'a> = &'a [(&'a str, &'a str)];

fn base_vars() -> Vec<(String, String)> {
    [
        ("APP_ENV", "development"),
        (
            "HOLOLIVE_H3_CERT_FILE",
            "/run/hololive-bot/certs/hololive-h3.crt",
        ),
        (
            "HOLOLIVE_H3_KEY_FILE",
            "/run/hololive-bot/certs/hololive-h3.key",
        ),
        ("POSTGRES_USER", "hololive_alarm_worker"),
        (PROFILE_FILE_ENV, FIXTURE),
        ("HOLODEX_API_KEY", "dummy-holodex"),
        ("IRIS_BASE_URL", "https://iris.internal:3443"),
        ("IRIS_BOT_TOKEN", "dummy-bot-token"),
        (
            "IRIS_H3_CA_CERT_FILE",
            "/run/hololive-bot/certs/iris-ca.pem",
        ),
        ("SETTINGS_DIR", MISSING_SETTINGS_DIR),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .collect()
}

fn env_with(overrides: Overrides<'_>) -> Env {
    let mut vars = base_vars();
    for (key, value) in overrides {
        vars.retain(|(existing, _)| existing != key);
        vars.push(((*key).to_owned(), (*value).to_owned()));
    }
    Env::from_pairs(vars)
}

fn production_env(overrides: Overrides<'_>) -> Env {
    let mut all = vec![
        ("APP_ENV", "production"),
        ("API_SECRET_KEY", "dummy-api-secret"),
        ("NOTIFICATION_EGRESS_ROLE", "owner"),
        ("NOTIFICATION_SCHEDULER_ROLE", "worker"),
    ];
    all.extend_from_slice(overrides);
    env_with(&all)
}

fn load(overrides: Overrides<'_>) -> Result<RuntimeConfig, Failure> {
    RuntimeConfig::load(&env_with(overrides))
}

fn rejection(env: &Env) -> String {
    match RuntimeConfig::load(env) {
        Ok(_) => String::from("accepted"),
        Err(error) => render(&error),
    }
}

fn assert_rejections(cases: &[(Overrides<'_>, &str)], build: fn(Overrides<'_>) -> Env) {
    for (overrides, want) in cases {
        let got = rejection(&build(overrides));
        assert!(
            got.contains(want),
            "{overrides:?}: want {want:?}, got {got:?}"
        );
    }
}
