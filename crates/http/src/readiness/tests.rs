use std::sync::Arc;

use hololive_db::postgres::fixture::{self, Proxy};
use hololive_db::postgres::{Pool, Tls};
use hololive_shared::health::Health;
use hololive_valkey::Valkey;
use hololive_valkey::testvalkey;
use http::StatusCode;
use http::header::CONTENT_TYPE;
use serde_json::json;
use tokio::time::Instant;

use super::{
    Check, Dependencies, Identity, PROBE_TIMEOUT, Probe, Reply, postgres_check, responder,
    valkey_check,
};

fn body(reply: &Reply) -> serde_json::Value {
    serde_json::from_slice(reply.body()).expect("json body")
}

#[tokio::test]
async fn detailed_bodies_keep_their_exact_bytes_per_identity() {
    let healthy = Check::new("postgres", || async { true });
    let failing = Check::new("valkey", || async { false });
    let cases = [
        (
            Identity::Runtime("alarm-worker"),
            vec![healthy.clone()],
            StatusCode::OK,
            r#"{"dependencies":{"postgres":true},"tasks":0,"runtime":"alarm-worker","status":"ready","uptime":"0s","version":"v1"}"#,
        ),
        (
            Identity::Plane("bot"),
            vec![failing, healthy],
            StatusCode::SERVICE_UNAVAILABLE,
            r#"{"dependencies":{"postgres":true,"valkey":false},"tasks":0,"plane":"bot","status":"not_ready","uptime":"0s","version":"v1"}"#,
        ),
        (
            Identity::Plane("admin"),
            Vec::new(),
            StatusCode::OK,
            r#"{"dependencies":{},"tasks":0,"plane":"admin","status":"ready","uptime":"0s","version":"v1"}"#,
        ),
    ];
    for (identity, checks, status, text) in cases {
        let probe = Probe { identity, checks };
        let reply = probe.reply(&Health::new("v1"), true).await;
        assert_eq!(reply.status(), status);
        assert_eq!(
            reply.headers()[CONTENT_TYPE],
            "application/json; charset=utf-8"
        );
        assert_eq!(std::str::from_utf8(reply.body()), Ok(text));
    }
}

#[tokio::test]
async fn brief_bodies_omit_dependencies() {
    for (identity, text) in [
        (
            Identity::Runtime("alarm-worker"),
            r#"{"tasks":0,"runtime":"alarm-worker","status":"not_ready","uptime":"0s","version":"v1"}"#,
        ),
        (
            Identity::Plane("bot"),
            r#"{"tasks":0,"plane":"bot","status":"not_ready","uptime":"0s","version":"v1"}"#,
        ),
    ] {
        let probe = Probe {
            identity,
            checks: vec![Check::new("postgres", || async { false })],
        };
        let reply = responder(probe, Arc::new(Health::new("v1")), false)().await;
        assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(std::str::from_utf8(reply.body()), Ok(text));
    }
}

#[tokio::test(start_paused = true)]
async fn stalled_checks_share_one_two_second_limit() {
    let stalled = |name| {
        Check::new(name, || async {
            tokio::time::sleep(PROBE_TIMEOUT * 2).await;
            true
        })
    };
    let probe = Probe {
        identity: Identity::Plane("admin"),
        checks: vec![
            stalled("postgres"),
            stalled("valkey"),
            Check::new("durable_store", || async { true }),
        ],
    };
    let started = Instant::now();

    let evaluated = probe.evaluate().await;

    assert_eq!(started.elapsed().as_secs(), 2);
    assert_eq!(
        evaluated,
        (
            false,
            Dependencies::from([
                ("durable_store", true),
                ("postgres", false),
                ("valkey", false)
            ])
        )
    );
}

#[tokio::test]
async fn a_panicking_check_turns_the_probe_not_ready() {
    let probe = Probe {
        identity: Identity::Plane("admin"),
        checks: vec![
            Check::new("postgres", || async { panic!("fixture panic") }),
            Check::new("valkey", || async { true }),
        ],
    };
    assert_eq!(
        probe.evaluate().await,
        (false, Dependencies::from([("valkey", true)]))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reachable_valkey_is_ready() {
    let valkey = Valkey::connect(&testvalkey::config(6))
        .await
        .expect("test valkey");
    let probe = Probe {
        identity: Identity::Runtime("alarm-worker"),
        checks: vec![valkey_check(valkey)],
    };
    assert_eq!(
        probe.evaluate().await,
        (true, Dependencies::from([("valkey", true)]))
    );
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
        identity: Identity::Runtime("alarm-worker"),
        checks: vec![postgres_check(pool)],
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
    assert_eq!(detailed["dependencies"], json!({"postgres": false}));
}
