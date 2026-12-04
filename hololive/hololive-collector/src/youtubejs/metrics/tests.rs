use std::sync::Arc;
use std::time::Duration;

use hololive_shared::exposition::Families;

use super::{RpcMetrics, export_proof};
use crate::youtubejs::testkit::{Answer, serve};
use crate::youtubejs::{
    ContentKind, ContentRequest, DEFAULT_RESPONSE_BODY_LIMIT, HealthResponse, HelperSocket,
    ProofStatus, RateLimiter,
};

const CONTENT: &str = r#"{"protocol_version":1,"items":[],"page_count":1,"exhausted":true,"continuity":"NOT_APPLICABLE","termination_reason":"exhausted"}"#;

fn content() -> ContentRequest {
    ContentRequest {
        channel_id: "UC_TEST".to_owned(),
        kind: ContentKind::Videos,
        max_results: 10,
        max_pages: 1,
        max_success_response_bytes: None,
    }
}

fn render(metrics: &RpcMetrics) -> String {
    let mut families = Families::default();
    metrics.export(&mut families);
    String::from_utf8(families.render()).expect("utf8")
}

fn sample(text: &str, series: &str) -> Option<f64> {
    text.lines()
        .find_map(|line| line.strip_prefix(series)?.strip_prefix(' '))
        .map(|value| value.parse().expect("number"))
}

fn phase(outcome: &str, phase: &str) -> String {
    format!(r#"{{operation="content",outcome="{outcome}",phase="{phase}"}}"#)
}

#[tokio::test]
async fn limiter_wait_is_measured_apart_from_the_helper() {
    let stub = serve(|_, _| Answer::Json(200, CONTENT.to_owned()));
    let limiter = Arc::new(RateLimiter::new(Duration::from_millis(200)));
    limiter.wait().await;
    let metrics = RpcMetrics::new(Duration::from_millis(200));
    let client = HelperSocket::new(&stub.socket, Duration::from_secs(5), Duration::from_secs(1))
        .rpc(Some(limiter), DEFAULT_RESPONSE_BODY_LIMIT)
        .with_metrics(Arc::clone(&metrics));
    client.fetch_content(&content()).await.expect("content");
    let text = render(&metrics);
    let waited = format!(
        "youtubejs_rpc_phase_duration_seconds_sum{}",
        phase("success", "rate_limit")
    );
    assert!(
        sample(&text, &waited).expect("rate limit sum") >= 0.15,
        "{text}"
    );
    let helper = format!(
        "youtubejs_rpc_phase_duration_seconds_count{}",
        phase("success", "helper")
    );
    assert_eq!(sample(&text, &helper), Some(1.0), "{text}");
    for phase in ["helper", "rate_limit"] {
        let series =
            format!(r#"youtubejs_rpc_phase_in_flight{{operation="content",phase="{phase}"}}"#);
        assert_eq!(sample(&text, &series), Some(0.0), "{text}");
    }
    assert_eq!(
        sample(&text, "youtubejs_rpc_request_interval_seconds"),
        Some(0.2)
    );
}

#[tokio::test]
async fn abandoned_admission_never_reaches_the_helper() {
    let stub = serve(|_, _| Answer::Json(200, CONTENT.to_owned()));
    let limiter = Arc::new(RateLimiter::new(Duration::from_secs(2)));
    limiter.wait().await;
    let metrics = RpcMetrics::new(Duration::from_secs(2));
    let client = HelperSocket::new(&stub.socket, Duration::from_secs(5), Duration::from_secs(1))
        .rpc(Some(limiter), DEFAULT_RESPONSE_BODY_LIMIT)
        .with_metrics(Arc::clone(&metrics));
    let request = content();
    let abandoned =
        tokio::time::timeout(Duration::from_millis(50), client.fetch_content(&request)).await;
    assert!(abandoned.is_err());
    let text = render(&metrics);
    let canceled = format!(
        "youtubejs_rpc_phase_duration_seconds_count{}",
        phase("canceled", "rate_limit")
    );
    assert_eq!(sample(&text, &canceled), Some(1.0), "{text}");
    let waiting = r#"youtubejs_rpc_phase_in_flight{operation="content",phase="rate_limit"}"#;
    assert_eq!(sample(&text, waiting), Some(0.0), "{text}");
    assert!(!text.contains(r#"phase="helper""#), "{text}");
    assert_eq!(stub.requests(), []);
}

#[tokio::test]
async fn helper_timeouts_are_their_own_outcome() {
    let stub = serve(|_, _| Answer::Hang(Duration::from_secs(5)));
    let metrics = RpcMetrics::new(Duration::ZERO);
    let client = HelperSocket::new(
        &stub.socket,
        Duration::from_millis(50),
        Duration::from_secs(1),
    )
    .rpc(None, DEFAULT_RESPONSE_BODY_LIMIT)
    .with_metrics(Arc::clone(&metrics));
    assert!(client.fetch_content(&content()).await.is_err());
    let text = render(&metrics);
    let timed_out = format!(
        "youtubejs_rpc_phase_duration_seconds_count{}",
        phase("timeout", "helper")
    );
    assert_eq!(sample(&text, &timed_out), Some(1.0), "{text}");
}

fn proof_text(health: Option<&HealthResponse>) -> String {
    let mut families = Families::default();
    export_proof(&mut families, health);
    String::from_utf8(families.render()).expect("utf8")
}

#[test]
fn unknown_proof_states_and_errors_are_bounded() {
    let health = HealthResponse {
        proof: Some(ProofStatus {
            state: "BROKEN".to_owned(),
            last_error: "Bad Code".to_owned(),
            ..ProofStatus::default()
        }),
        ..HealthResponse::default()
    };
    let text = proof_text(Some(&health));
    assert!(
        text.contains(r#"youtubejs_po_proof_state{state="UNRECOGNIZED"} 1"#),
        "{text}"
    );
    assert!(
        text.contains(r#"youtubejs_po_proof_state{state="NONE"} 0"#),
        "{text}"
    );
    assert!(
        text.contains(r#"youtubejs_po_proof_last_error{code="unrecognized"} 1"#),
        "{text}"
    );
    let absent = proof_text(Some(&HealthResponse::default()));
    assert!(
        absent.contains(r#"youtubejs_po_proof_state{state="NONE"} 1"#),
        "{absent}"
    );
    assert!(
        !absent.contains("youtubejs_po_proof_minted_total"),
        "{absent}"
    );
}
