use hololive_db::postgres::fixture::{self, Proxy};
use hololive_db::postgres::{Pool, Tls};
use hololive_shared::health::Health;
use hololive_valkey::Valkey;
use hololive_valkey::testvalkey;
use http::StatusCode;

use super::{Body, Dependencies, Probe, respond};

fn body(reply: &super::Reply) -> serde_json::Value {
    serde_json::from_slice(reply.body()).expect("json body")
}

#[test]
fn bodies_encode_fields_and_hide_empty_runtimes() {
    let reply = respond(
        &Body {
            dependencies: None,
            tasks: 3,
            runtime: "",
            status: "not_ready",
            uptime: "1s".to_owned(),
            version: "dev",
        },
        false,
    );
    assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body(&reply),
        serde_json::json!({
            "tasks": 3,
            "status": "not_ready",
            "uptime": "1s",
            "version": "dev",
        })
    );
    assert_eq!(
        reply.headers()[http::header::CONTENT_TYPE],
        "application/json; charset=utf-8"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reachable_dependencies_are_ready_and_listed_only_in_detail() {
    let valkey = Valkey::connect(&testvalkey::config(6))
        .await
        .expect("test valkey");
    let probe = Probe {
        runtime: "alarm-worker",
        postgres: None,
        valkey: Some(valkey),
    };
    let health = Health::new("v1");
    let detailed = probe.reply(&health, true).await;
    assert_eq!(detailed.status(), StatusCode::OK);
    let detailed = body(&detailed);
    assert_eq!(detailed["status"], "ready");
    assert_eq!(detailed["runtime"], "alarm-worker");
    assert_eq!(detailed["version"], "v1");
    assert_eq!(
        detailed["dependencies"],
        serde_json::json!({"valkey": true})
    );
    let public = body(&probe.reply(&health, false).await);
    assert!(public.get("dependencies").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_postgres_turns_the_probe_not_ready() {
    let server = fixture::server();
    let (proxy, port) = Proxy::start((server.host.clone(), server.port)).await;
    let pool = Pool::open(
        &server.config_at("127.0.0.1", port, Tls::Disable),
        &fixture::options(),
    )
    .await
    .expect("open pool through proxy");
    let probe = Probe {
        runtime: "",
        postgres: Some(pool),
        valkey: None,
    };
    assert_eq!(
        probe.evaluate().await,
        (true, Dependencies::from([("postgres", true)]))
    );
    proxy.freeze_existing();
    proxy.swallow_new();
    let reply = probe.reply(&Health::new("v1"), true).await;
    assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
    let detailed = body(&reply);
    assert_eq!(detailed["status"], "not_ready");
    assert_eq!(
        detailed["dependencies"],
        serde_json::json!({"postgres": false})
    );
    assert!(detailed.get("runtime").is_none());
}
