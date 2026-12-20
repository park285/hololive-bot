mod assembly;
mod group;
mod identity;
mod units;

use std::path::Path;

use envutil::Env;
use workercontract::PROFILE_FILE_ENV;

pub const PROFILE_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../crates/alarm-core/src/config/testdata/stack-worker-profile-alarm-worker.json"
);

pub fn env(settings_dir: &Path, overrides: &[(&str, &str)]) -> Env {
    let settings_dir = settings_dir.to_string_lossy().into_owned();
    let mut vars: Vec<(String, String)> = [
        ("APP_ENV", "development"),
        ("API_SECRET_KEY", "fixture-key"),
        (
            "HOLOLIVE_H3_CERT_FILE",
            "/run/hololive-bot/certs/hololive-h3.crt",
        ),
        (
            "HOLOLIVE_H3_KEY_FILE",
            "/run/hololive-bot/certs/hololive-h3.key",
        ),
        ("POSTGRES_USER", "hololive_alarm_worker"),
        ("POSTGRES_SSLMODE", "disable"),
        (PROFILE_FILE_ENV, PROFILE_FIXTURE),
        ("HOLODEX_API_KEY", "dummy-holodex"),
        ("IRIS_BASE_URL", "https://iris.internal:3443"),
        ("IRIS_BOT_TOKEN", "dummy-bot-token"),
        (
            "IRIS_H3_CA_CERT_FILE",
            "/run/hololive-bot/certs/iris-ca.pem",
        ),
        ("SETTINGS_DIR", settings_dir.as_str()),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .collect();
    for (key, value) in overrides {
        vars.retain(|(existing, _)| existing != key);
        vars.push(((*key).to_owned(), (*value).to_owned()));
    }
    Env::from_pairs(vars)
}
