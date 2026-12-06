use std::time::Duration;

use envutil::Env;
use hololive_process::duration;
use serde_json::{Value, json};

use crate::failure::render;
use crate::runtimepolicy;
use crate::secret::Secret;
use crate::settings::{
    ServerSettings, Strict, required_millis, required_positive_int, required_seconds,
    validate_server_transports,
};

const GOLDEN: &str = include_str!("../testdata/golden.jsonl");
const KEY: &str = "CFGREC_VALUE";

fn text(row: &Value, key: &str) -> String {
    row[key].as_str().expect("string field").to_owned()
}

fn value_env(row: &Value) -> Env {
    Env::from_pairs(row["value"].as_str().map(|value| (KEY, value)))
}

fn outcome<T>(
    result: Result<T, impl std::error::Error + 'static>,
    ok: impl Fn(T) -> Value,
) -> Value {
    match result {
        Ok(value) => json!({"ok": ok(value), "err": null}),
        Err(error) => json!({"err": render(&error)}),
    }
}

fn nanos(duration: Duration) -> Value {
    json!(u64::try_from(duration.as_nanos()).expect("fits"))
}

fn strict(row: &Value, read: impl Fn(&mut Strict<'_>) -> Value) -> Value {
    let env = value_env(row);
    let mut strict = Strict::new(&env);
    let value = read(&mut strict);
    match strict.finish("golden") {
        Ok(()) => json!({"ok": value, "err": null}),
        Err(error) => json!({"err": error.errors.to_string()}),
    }
}

fn replay_env(row: &Value) -> Value {
    let env = value_env(row);
    match row["fn"].as_str().expect("fn") {
        "required_positive_int" => {
            outcome(required_positive_int(&env, KEY, 7), |value| json!(value))
        }
        "required_seconds" => outcome(required_seconds(&env, KEY, Duration::from_secs(2)), nanos),
        "required_millis" => outcome(
            required_millis(&env, KEY, Duration::from_millis(1_500)),
            nanos,
        ),
        "strict_seconds" => strict(row, |strict| {
            json!(
                strict
                    .seconds(KEY, time::Duration::seconds(90))
                    .whole_nanoseconds()
            )
        }),
        "strict_millis" => strict(row, |strict| {
            json!(
                strict
                    .millis(KEY, time::Duration::milliseconds(1_500))
                    .whole_nanoseconds()
            )
        }),
        _ => strict(row, |strict| json!(strict.int(KEY, 3))),
    }
}

fn replay_server(row: &Value) -> Value {
    let vars = row["env"]
        .as_object()
        .expect("env")
        .iter()
        .map(|(key, value)| (key.clone(), value.as_str().expect("env value").to_owned()));
    match ServerSettings::from_env(&Env::from_pairs(vars), Secret::new("fixture-key")) {
        Err(error) => json!({"err": error.to_string()}),
        Ok(server) => json!({
            "err": null,
            "validate": validate_server_transports(&server).err().map(|error| render(&error)),
            "ok": {
                "port": server.port, "api_key": server.api_key.expose(),
                "http_transports": server.http_transports, "h3_addr": server.h3_addr,
                "h3_cert_file": server.h3_cert_file, "h3_key_file": server.h3_key_file,
                "short_link_addr": server.short_link_addr, "metrics_addr": server.metrics_addr,
                "pprof_addr": server.pprof_addr,
            },
        }),
    }
}

fn error_text<E: std::error::Error + 'static>(result: Result<impl Sized, E>) -> Value {
    json!(result.err().map(|error| render(&error)))
}

fn replay_policy(row: &Value) -> Value {
    let err = match row["fn"].as_str().expect("fn") {
        "egress" => error_text(runtimepolicy::validate_no_notification_egress_ownership(
            "collector",
            &text(row, "egress"),
            &text(row, "scheduler"),
        )),
        "require_role" => error_text(runtimepolicy::require_notification_role_env(
            "collector",
            runtimepolicy::NOTIFICATION_EGRESS_ROLE_ENV,
            &text(row, "value"),
            &[runtimepolicy::NOTIFICATION_EGRESS_ROLE_OFF],
        )),
        "ssl" => error_text(runtimepolicy::validate_postgres_ssl_mode(
            &text(row, "environment"),
            &text(row, "mode"),
            "",
        )),
        "base_url" => error_text(runtimepolicy::validate_official_schedule_base_url(&text(
            row, "value",
        ))),
        _ => error_text(runtimepolicy::validate_holodex_api_key(&text(row, "value"))),
    };
    json!({"err": err})
}

fn replay(row: &Value) -> Value {
    match row["fn"].as_str().expect("fn") {
        "server" => replay_server(row),
        "egress" | "require_role" | "ssl" | "base_url" | "holodex_key" => replay_policy(row),
        "duration" => {
            let nanos = row["nanos"].as_u64().expect("nanos");
            json!({"text": duration::format(Duration::from_nanos(nanos))})
        }
        _ => replay_env(row),
    }
}

fn expected(row: &Value, got: &Value) -> Value {
    let mut want = serde_json::Map::new();
    for key in got.as_object().expect("object").keys() {
        want.insert(key.clone(), row[key].clone());
    }
    if !row["err"].is_null() {
        want.remove("ok");
    }
    Value::Object(want)
}

#[test]
fn config_helpers_match_the_go_recording() {
    let mut mismatches = Vec::new();
    for line in GOLDEN.lines() {
        let row: Value = serde_json::from_str(line).expect("golden row");
        let got = replay(&row);
        let want = expected(&row, &got);
        if got != want {
            mismatches.push(format!("{line}\n  rust: {got}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
