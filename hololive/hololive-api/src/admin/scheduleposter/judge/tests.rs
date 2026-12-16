use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use super::{ClassifyError, Judge, JudgeError, Scores};
use crate::admin::scheduleposter::tests::fixture;
use crate::admin::scheduleposter::tests::harness::go_testdata;
use crate::admin::scheduleposter::tests::server::{Reply, Server, serve};
use crate::gemini::{self, Endpoint};
use crate::scheduleposter::{Image, ImageType, PostAnswer, PostKind};

const DECIDE_BODY: &str = "明日は21時から歌枠！\n\"引用\" と改行";

fn image(data: &[u8]) -> Image {
    Image {
        mime: ImageType::Jpeg,
        data: data.to_vec(),
    }
}

async fn decision_server(status: u16, body: &'static str) -> (Server, Judge) {
    let server = serve(move |_| Reply::json(status, body)).await;
    let key = "test-key-0123456789abcdef".parse().expect("key");
    let endpoint = Endpoint {
        base_url: server.url.clone(),
        timeout: Duration::from_secs(5),
    };
    let decisions =
        gemini::Client::with_endpoint(key, &endpoint, crate::netguard::Policy::loopback())
            .expect("client");
    let judge = Judge::new(decisions, fixture::vertex(&server.url));
    (server, judge)
}

fn own_fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src/admin/scheduleposter/testdata")
        .join(name);
    std::fs::read_to_string(path)
        .expect("fixture")
        .trim_end()
        .to_owned()
}

fn go_fixture(name: &str) -> Value {
    serde_json::from_slice(&std::fs::read(go_testdata(name)).expect("go fixture"))
        .expect("go fixture json")
}

const ANSWERED: &str = r#"{"answers":{"is_schedule":{"type":"noul","noul":0.93,"confidence":0.93},"one_week":{"type":"noul","noul":0.91,"confidence":0.91},"one_streamer":{"type":"noul","noul":0.92,"confidence":0.92}},"usage":{"total_tokens":1533,"total_input_tokens":1533,"total_output_tokens":0}}"#;

#[tokio::test]
async fn judge_sends_the_go_request_bytes_and_reads_scores() {
    let (server, judge) = decision_server(200, ANSWERED).await;
    let (scores, spent) = judge.judge(&image(b"jpeg-bytes")).await;
    assert_eq!(
        scores.expect("scores"),
        Scores {
            schedule: 0.93,
            one_week: 0.91,
            one_streamer: 0.92,
        }
    );
    assert_eq!((spent.model.as_str(), spent.prompt), (gemini::MODEL, 1533));
    let seen = server.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].text(), own_fixture("request_judge_poster.json"));
    let (_, _) = judge.judge(&image(b"jpeg")).await;
    let body: Value = serde_json::from_str(&server.seen()[1].text()).expect("json body");
    assert_eq!(body, go_fixture("poster_decision_request.json"));
}

#[tokio::test]
async fn noul_answers_accept_full_zero_to_one_range() {
    let (_server, judge) = decision_server(
        200,
        r#"{"answers":{"is_schedule":{"type":"noul","noul":0.0,"confidence":1.0},"one_week":{"type":"noul","noul":1.0,"confidence":1.0},"one_streamer":{"type":"noul","noul":0.0,"confidence":1.0}}}"#,
    )
    .await;
    let (scores, _) = judge.judge(&image(b"jpeg")).await;
    assert_eq!(
        scores.expect("boundary scores"),
        Scores {
            schedule: 0.0,
            one_week: 1.0,
            one_streamer: 0.0
        }
    );
    let (_server, judge) = decision_server(
        200,
        r#"{"answers":{"is_schedule":{"type":"noul","noul":0.997,"confidence":0.997},"one_week":{"type":"noul","noul":0.004,"confidence":0.996},"one_streamer":{"type":"noul","noul":1.0,"confidence":1.0}},"usage":{"total_input_tokens":15}}"#,
    )
    .await;
    let (scores, _) = judge.judge(&image(b"jpeg")).await;
    assert_eq!(
        scores.expect("scores"),
        Scores {
            schedule: 0.997,
            one_week: 0.004,
            one_streamer: 1.0,
        }
    );
    let (_server, judge) = decision_server(
        200,
        r#"{"answers":{"schedule_info":{"type":"noul","noul":0.998,"confidence":0.998},"kind":{"type":"choice","choice":"announce"}},"usage":{"total_input_tokens":15}}"#,
    )
    .await;
    let (answer, _) = judge.classify_post(DECIDE_BODY).await;
    assert_eq!(
        answer.expect("answer"),
        PostAnswer {
            schedule_info: 0.998,
            kind: PostKind::Announce,
        }
    );
}

type StatusCase = (u16, &'static str, &'static str);

const JUDGE_FAILURES: [StatusCase; 13] = [
    (
        400,
        r#"{"error":{"status":"FAILED_PRECONDITION","details":42}}"#,
        "unavailable",
    ),
    (
        400,
        r#"{"error":{"message":"Unable to process input image.","code":"invalid_request"}}"#,
        "candidate",
    ),
    (
        200,
        r#"{"prompt_feedback":{"block_reason":"SAFETY"},"usage":{"total_input_tokens":10}}"#,
        "candidate",
    ),
    (
        200,
        r#"{"answers":{"is_schedule":{"noul":0.9},"one_week":{"noul":0.9}}}"#,
        "candidate",
    ),
    (200, r#"{"answers":"#, "candidate"),
    (
        429,
        r#"{"error":{"code":429,"message":"quota","status":"RESOURCE_EXHAUSTED"}}"#,
        "unavailable",
    ),
    (503, "", "unavailable"),
    (
        500,
        r#"{"error":{"code":500,"message":"internal","status":"INTERNAL"}}"#,
        "retry",
    ),
    (
        403,
        r#"{"error":{"code":403,"message":"Permission denied","status":"PERMISSION_DENIED"}}"#,
        "unavailable",
    ),
    (
        400,
        r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"API_KEY_INVALID"}]}}"#,
        "unavailable",
    ),
    (
        400,
        r#"{"error":{"code":400,"message":"User location is not supported for the API use.","status":"FAILED_PRECONDITION"}}"#,
        "unavailable",
    ),
    (
        200,
        r#"{"answers":{"is_schedule":{"noul":0.9},"one_week":{"noul":0.9},"one_streamer":{}}}"#,
        "candidate",
    ),
    (
        200,
        r#"{"answers":{"is_schedule":{"noul":1.5},"one_week":{"noul":0.9},"one_streamer":{"noul":0.9}}}"#,
        "candidate",
    ),
];

#[tokio::test]
async fn judge_failures_blame_the_candidate_the_service_or_nobody() {
    let cases = JUDGE_FAILURES;
    for (status, body, want) in cases {
        let (_server, judge) = decision_server(status, body).await;
        let error = judge.judge(&image(b"jpeg")).await.0.expect_err(body);
        let got = match error {
            JudgeError::Unjudgeable(_) => "candidate",
            JudgeError::Unavailable(_) => "unavailable",
            JudgeError::Other(_) => "retry",
        };
        assert_eq!(got, want, "{status} {body}");
    }
}

#[tokio::test]
async fn classify_post_sends_the_go_request_bytes_and_reads_only_post_answers() {
    let (server, judge) = decision_server(
        200,
        r#"{"answers":{"schedule_info":{"type":"noul","noul":0,"confidence":"unused"},"kind":{"type":"choice","choice":"cancel"}},"usage":{"total_input_tokens":17},"prompt_feedback":{"block_reason_message":42}}"#,
    )
    .await;
    let (answer, spent) = judge.classify_post(DECIDE_BODY).await;
    assert_eq!(
        answer.expect("answer"),
        PostAnswer {
            schedule_info: 0.0,
            kind: PostKind::Cancel,
        }
    );
    assert_eq!(spent.prompt, 17);
    let request_body = server.seen()[0].text();
    assert_eq!(request_body, own_fixture("request_decide_post.json"));
    let body: Value = serde_json::from_str(&request_body).expect("json body");
    assert_eq!(
        body["questions"],
        go_fixture("changes/decide_questions.json")
    );
}

fn classified(error: &ClassifyError) -> &'static str {
    match error {
        ClassifyError::Blocked(_) => "post:blocked",
        ClassifyError::BadAnswer(_) => "post:bad_answer",
        ClassifyError::ServiceFailed(_) => "service",
        ClassifyError::Unknown(_) => "unknown",
    }
}

async fn classify(status: u16, body: &'static str) -> &'static str {
    let (server, judge) = decision_server(status, body).await;
    let error = judge.classify_post("本文").await.0.expect_err(body);
    assert_eq!(server.seen().len(), 1, "{body}");
    classified(&error)
}

#[tokio::test]
async fn classify_post_closes_failures_caused_by_the_post() {
    let cases: [(&'static str, &str); 8] = [
        (
            r#"{"prompt_feedback":{"block_reason":"SAFETY"},"usage":{"total_input_tokens":10}}"#,
            "post:blocked",
        ),
        (
            r#"{"answers":{"schedule_info":{"type":"noul"},"kind":{"type":"choice","choice":"cancel"}}}"#,
            "post:bad_answer",
        ),
        (
            r#"{"answers":{"schedule_info":{"noul":0.9}}}"#,
            "post:bad_answer",
        ),
        (
            r#"{"answers":{"kind":{"choice":"change"}}}"#,
            "post:bad_answer",
        ),
        (
            r#"{"answers":{"schedule_info":{"noul":1.2},"kind":{"choice":"change"}}}"#,
            "post:bad_answer",
        ),
        (
            r#"{"answers":{"schedule_info":{"noul":-0.1},"kind":{"choice":"change"}}}"#,
            "post:bad_answer",
        ),
        (
            r#"{"answers":{"schedule_info":{"noul":0.9},"kind":{"choice":"maybe"}}}"#,
            "post:bad_answer",
        ),
        (r#"{"answers":"#, "post:bad_answer"),
    ];
    for (body, want) in cases {
        assert_eq!(classify(200, body).await, want, "{body}");
    }
    for body in [
        r#"{"error":{"code":"safety","message":"blocked"}}"#,
        r#"{"error":{"code":"prohibited_content","message":"blocked"}}"#,
        r#"{"error":{"code":"blocklist","message":"blocked"}}"#,
        r#"{"error":{"code":"image_safety","message":"blocked"}}"#,
        r#"{"error":{"code":"content_blocked","message":"blocked"}}"#,
        r#"{"error":{"code":"safety","details":42}}"#,
    ] {
        assert_eq!(classify(400, body).await, "post:blocked", "{body}");
    }
}

const SERVICE_OR_UNKNOWN: [StatusCase; 13] = [
    (
        400,
        r#"{"error":{"code":"invalid_request","message":"bad"}}"#,
        "service",
    ),
    (
        400,
        r#"{"error":{"code":"quota_exceeded","message":"bad"}}"#,
        "service",
    ),
    (
        400,
        r#"{"error":{"code":400,"message":"API key not valid.","status":"INVALID_ARGUMENT"}}"#,
        "service",
    ),
    (400, r#"{"error":{"message":"bad"}}"#, "service"),
    (400, "Bad Request", "service"),
    (401, r#"{"error":{"code":401}}"#, "service"),
    (
        403,
        r#"{"error":{"code":403,"status":"PERMISSION_DENIED"}}"#,
        "service",
    ),
    (404, "", "service"),
    (
        429,
        r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED"}}"#,
        "service",
    ),
    (503, "", "service"),
    (
        500,
        r#"{"error":{"code":500,"status":"INTERNAL"}}"#,
        "unknown",
    ),
    (502, "", "unknown"),
    (504, "", "unknown"),
];

#[tokio::test]
async fn classify_post_separates_service_from_unknown_failures() {
    let cases = SERVICE_OR_UNKNOWN;
    for (status, body, want) in cases {
        assert_eq!(classify(status, body).await, want, "{status} {body}");
    }
}

#[tokio::test]
async fn classify_post_blames_a_refused_connection_on_the_service() {
    let socket = tokio::net::TcpSocket::new_v4().expect("socket");
    socket
        .bind((std::net::Ipv4Addr::LOCALHOST, 0).into())
        .expect("bind");
    let address = socket.local_addr().expect("address");
    let key = "test-key-0123456789abcdef".parse().expect("key");
    let endpoint = Endpoint {
        base_url: format!("http://{address}"),
        timeout: Duration::from_secs(5),
    };
    let decisions =
        gemini::Client::with_endpoint(key, &endpoint, crate::netguard::Policy::loopback())
            .expect("client");
    let judge = Judge::new(decisions, fixture::vertex(&endpoint.base_url));
    let error = judge.classify_post("本文").await.0.expect_err("refused");
    assert_eq!(classified(&error), "service");
    let judged = judge.judge(&image(b"jpeg")).await.0.expect_err("refused");
    assert!(judged.unavailable());
}
