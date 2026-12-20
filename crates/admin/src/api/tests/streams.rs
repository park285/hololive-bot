use serde::Deserialize;

use super::harness::{Harness, Setup};
use super::holodex::{Upstream, provider};

#[derive(Deserialize)]
struct Captured {
    path: String,
    status: u16,
    body: String,
}

const PARTIAL: &str = r#"[
{"path": "/api/holo/streams/live?org=all", "status": 500, "body": "{\"error\":\"Failed to get live streams\"}"},
{"path": "/api/holo/streams/live?org=hololive", "status": 200, "body": "{\"status\":\"ok\",\"org\":\"hololive\",\"streams\":[{\"id\":\"live-1\",\"title\":\"Live stream\",\"channel_id\":\"channel-live\",\"channel_name\":\"Live Member\",\"status\":\"live\",\"thumbnail\":\"https://i.ytimg.com/vi/live-1/mqdefault.jpg\",\"link\":\"https://www.youtube.com/watch?v=live-1\",\"channel\":{\"id\":\"channel-live\",\"name\":\"Live Member\",\"org\":\"Hololive\"},\"is_premiere\":false}]}"},
{"path": "/api/holo/streams/live?org=vspo", "status": 500, "body": "{\"error\":\"Failed to get live streams\"}"},
{"path": "/api/holo/streams/upcoming?org=all", "status": 500, "body": "{\"error\":\"Failed to get upcoming streams\"}"},
{"path": "/api/holo/streams/upcoming?org=hololive", "status": 200, "body": "{\"status\":\"ok\",\"org\":\"hololive\",\"streams\":[]}"},
{"path": "/api/holo/streams/upcoming?org=vspo", "status": 500, "body": "{\"error\":\"Failed to get upcoming streams\"}"}
]"#;

const FAILED: &str = r#"[
{"path": "/api/holo/streams/live?org=all", "status": 500, "body": "{\"error\":\"Failed to get live streams\"}"},
{"path": "/api/holo/streams/live?org=hololive", "status": 500, "body": "{\"error\":\"Failed to get live streams\"}"},
{"path": "/api/holo/streams/live?org=vspo", "status": 500, "body": "{\"error\":\"Failed to get live streams\"}"},
{"path": "/api/holo/streams/upcoming?org=all", "status": 500, "body": "{\"error\":\"Failed to get upcoming streams\"}"},
{"path": "/api/holo/streams/upcoming?org=hololive", "status": 500, "body": "{\"error\":\"Failed to get upcoming streams\"}"},
{"path": "/api/holo/streams/upcoming?org=vspo", "status": 500, "body": "{\"error\":\"Failed to get upcoming streams\"}"}
]"#;

async fn replay(upstream: Upstream, captured: &'static str) {
    let harness = Harness::with(Setup {
        streams: Some(provider(upstream).await),
        ..Setup::default()
    })
    .await;
    let steps: Vec<Captured> = serde_json::from_str(captured).expect("captured");
    for step in steps {
        let answer = harness.get(&step.path).await;
        assert_eq!(
            (answer.status, answer.body.as_ref()),
            (step.status, step.body.as_bytes()),
            "{}",
            step.path
        );
        assert_eq!(
            answer.header("content-type"),
            "application/json; charset=utf-8",
            "{}",
            step.path
        );
    }
    harness.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_org_results_answer_like_go_without_a_partial_body() {
    replay(Upstream::HololiveOnly, PARTIAL).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_org_results_answer_like_go() {
    replay(Upstream::NothingFound, FAILED).await;
}
