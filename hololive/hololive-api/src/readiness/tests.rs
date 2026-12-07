use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use hololive_shared::health::Health;
use http::StatusCode;
use http::header::CONTENT_TYPE;
use serde_json::Value;

use super::{Check, Probe, postgres_check, responder, valkey_check};

fn decode_body(reply: &hololive_shared::httpserver::Reply) -> Value {
    assert_eq!(
        reply
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/json; charset=utf-8")
    );
    serde_json::from_slice(reply.body()).expect("valid readiness json")
}

fn golden_keys(doc: &Value) -> BTreeSet<String> {
    doc.as_object()
        .expect("readiness json object")
        .keys()
        .cloned()
        .collect()
}

#[tokio::test]
async fn readiness_golden_ready_not_ready_and_no_checks() {
    let health = Health::new("1.2.3-test");

    let ready_probe = Probe::with_checks(
        "bot",
        vec![
            Check::new("postgres", || async { true }),
            Check::new("valkey", || async { true }),
        ],
    );
    let ready_reply = ready_probe.reply(&health, true).await;
    assert_eq!(ready_reply.status(), StatusCode::OK);
    let ready_doc = decode_body(&ready_reply);
    assert_eq!(ready_doc["status"], "ready");
    assert_eq!(ready_doc["plane"], "bot");
    assert_eq!(
        ready_doc["dependencies"],
        serde_json::json!({"postgres": true, "valkey": true})
    );
    assert!(ready_doc.get("workerProfile").is_none());
    assert_eq!(
        golden_keys(&ready_doc),
        BTreeSet::from([
            "dependencies".to_owned(),
            "goroutines".to_owned(),
            "plane".to_owned(),
            "status".to_owned(),
            "uptime".to_owned(),
            "version".to_owned(),
        ])
    );

    let degraded_probe = Probe::with_checks(
        "admin",
        vec![
            Check::new("postgres", || async { true }),
            Check::new("valkey", || async { false }),
        ],
    );
    let degraded_reply = degraded_probe.reply(&health, true).await;
    assert_eq!(degraded_reply.status(), StatusCode::SERVICE_UNAVAILABLE);
    let degraded_doc = decode_body(&degraded_reply);
    assert_eq!(degraded_doc["status"], "not_ready");
    assert_eq!(
        degraded_doc["dependencies"],
        serde_json::json!({"postgres": true, "valkey": false})
    );

    let empty_probe = Probe::new("admin");
    let empty_reply = empty_probe.reply(&health, true).await;
    assert_eq!(empty_reply.status(), StatusCode::OK);
    let empty_doc = decode_body(&empty_reply);
    assert_eq!(empty_doc["dependencies"], serde_json::json!({}));
}

#[tokio::test]
async fn readiness_times_out_nil_fails_closed_and_omits_dependencies_when_brief() {
    let health = Arc::new(Health::new("dev"));
    let mut slow_probe = Probe::with_checks(
        "admin",
        vec![
            Check::new("slow", || async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                true
            }),
            postgres_check(None),
            valkey_check(None),
        ],
    );
    slow_probe.timeout = Duration::from_millis(15);

    let detailed = slow_probe.reply(&health, true).await;
    assert_eq!(detailed.status(), StatusCode::SERVICE_UNAVAILABLE);
    let detailed_doc = decode_body(&detailed);
    assert_eq!(detailed_doc["status"], "not_ready");
    assert_eq!(
        detailed_doc["dependencies"],
        serde_json::json!({"postgres": false, "slow": false, "valkey": false})
    );

    let call = responder(Probe::new("bot"), health, false);
    let brief = call().await;
    assert_eq!(brief.status(), StatusCode::OK);
    let brief_doc = decode_body(&brief);
    assert!(brief_doc.get("dependencies").is_none());
    assert_eq!(brief_doc["plane"], "bot");
}
