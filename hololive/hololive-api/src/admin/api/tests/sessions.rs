use http::Method;

use super::harness::Harness;

const PATH: &str = "/api/holo/x-spaces/session";

#[tokio::test]
async fn submitted_cookies_are_sealed_and_a_stale_revision_is_not_accepted() {
    let harness = Harness::new().await;
    let auth = "a".repeat(40);
    let csrf = "b".repeat(64);
    let body = format!(r#"{{"authToken":"{auth}","csrfToken":"{csrf}","expectedRevision":"0"}}"#);
    for accepted in [true, false] {
        let answer = harness.send(Method::POST, PATH, Some(&body)).await;
        assert_eq!(answer.status, 200);
        let text = String::from_utf8_lossy(&answer.body).into_owned();
        assert!(!text.contains(&auth) && !text.contains(&csrf));
        let response = answer.json();
        assert_eq!(response["accepted"], accepted);
        assert_eq!(response["connection"]["revision"], "1");
        assert_eq!(response["connection"]["candidateState"], "pending");
    }
    harness.stop().await;
}

#[tokio::test]
async fn a_malformed_revision_is_a_bad_request_and_nothing_is_stored() {
    let harness = Harness::new().await;
    let auth = "a".repeat(40);
    let csrf = "b".repeat(64);
    for revision in ["", "01", "-1", "x"] {
        let body = format!(
            r#"{{"authToken":"{auth}","csrfToken":"{csrf}","expectedRevision":"{revision}"}}"#
        );
        let answer = harness.send(Method::POST, PATH, Some(&body)).await;
        assert_eq!(answer.status, 400, "{revision:?}");
    }
    let status = harness.send(Method::GET, PATH, None).await;
    assert_eq!(status.json()["connection"]["revision"], "0");
    harness.stop().await;
}

#[tokio::test]
async fn invalid_or_oversized_cookies_are_rejected_without_echo() {
    let harness = Harness::new().await;
    let oversized = format!(
        r#"{{"authToken":"{}","csrfToken":"short","expectedRevision":"0"}}"#,
        "a".repeat(5000)
    );
    let short = r#"{"authToken":"short","csrfToken":"short","expectedRevision":"0"}"#.to_owned();
    for body in [short, oversized] {
        let answer = harness.send(Method::POST, PATH, Some(&body)).await;
        assert_eq!(answer.status, 400);
        assert!(!String::from_utf8_lossy(&answer.body).contains("authToken"));
    }
    harness.stop().await;
}
