use std::assert_matches;
use std::time::Duration;

use hololive_api_shared::scheduleposter::{Image, ImageType};
use llm::gemini::ApiError;
use tokio::time::Instant;

use super::*;
use crate::config::{Config, RowStageConfig, ThinkingLevel};
use crate::requests;
use crate::tests::fixture;
use crate::tests::server::{Reply, Server, serve};

const PATH: &str = "/v1/projects/test-project/locations/global/publishers/google/models/";

fn image() -> Image {
    Image {
        mime: ImageType::Jpeg,
        data: b"jpeg-bytes".to_vec(),
    }
}

fn stages() -> (RowStageConfig, RowStageConfig, RowStageConfig) {
    let config = Config::from_json(
        br#"{"targets":[{"x_user_id":"1","channel_id":"UCROQtXcp2loQEmvpe5rhJzQ"}],"translation":{"project":"example-project","rows":{"extract":{"temperature":0.3}}}}"#,
    )
    .expect("config");
    let rows = config.translation.rows;
    (rows.extract, rows.translate, rows.matching)
}

fn stop(text: &str) -> String {
    serde_json::json!({
        "candidates": [{"content": {"role": "model", "parts": [{"text": text}]}, "finishReason": "STOP"}],
        "usageMetadata": {"promptTokenCount": 900, "candidatesTokenCount": 40},
    })
    .to_string()
}

async fn stream_server(replies: Vec<Vec<String>>) -> Server {
    let replies = std::sync::Mutex::new(replies.into_iter());
    serve(move |seen| {
        fixture::token_reply(seen).unwrap_or_else(|| {
            let chunks = replies.lock().expect("replies").next().unwrap_or_default();
            let refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
            Reply::events(&refs)
        })
    })
    .await
}

fn fixture_body(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/src/testdata/request_{name}.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture")
    .trim_end_matches('\n')
    .to_owned()
}

async fn call(
    vertex: &Vertex,
    model: &str,
    request: &(Vec<Content>, GenerationConfig),
    timeout: Option<Duration>,
) -> (Result<Response, VertexError>, Usage) {
    vertex
        .generate(&Call {
            model,
            contents: &request.0,
            config: &request.1,
            timeout,
            deadline: Instant::now() + Duration::from_hours(1),
        })
        .await
}

#[tokio::test]
async fn requests_match_their_recorded_bytes() {
    let server = stream_server(vec![vec![stop("{}")]; 3]).await;
    let vertex = fixture::vertex(&server.url);
    let (extract, translate, matching) = stages();
    let cases = [
        (
            "extract",
            extract.model.clone(),
            requests::extract_request(&extract, &image(), "EXTRACT PROMPT"),
            extract.timeout(),
            "900",
        ),
        (
            "translate",
            translate.model.clone(),
            requests::translate_request(&translate, "TRANSLATE PROMPT"),
            translate.timeout(),
            "180",
        ),
        (
            "match",
            matching.model.clone(),
            requests::match_request(&matching, "MATCH PROMPT"),
            matching.timeout(),
            "180",
        ),
    ];
    for (name, model, request, timeout, header) in &cases {
        let (result, _) = call(&vertex, model, request, Some(*timeout)).await;
        result.expect("response");
        let seen = server
            .requests(":streamGenerateContent")
            .pop()
            .expect("request");
        assert_eq!(seen.text(), fixture_body(name), "{name}");
        assert_eq!(
            seen.uri,
            format!("{PATH}{model}:streamGenerateContent?alt=sse")
        );
        assert_eq!(seen.header("authorization"), Some("Bearer vertex-token"));
        assert_eq!(seen.header("content-type"), Some("application/json"));
        assert_eq!(seen.header("x-server-timeout"), Some(*header));
    }
}

#[tokio::test]
async fn period_request_matches_its_recording_and_takes_the_caller_deadline() {
    let server = stream_server(vec![vec![stop("{}")]]).await;
    let vertex = fixture::vertex(&server.url);
    let request = requests::period_request(&image());
    let (result, _) = vertex
        .generate(&Call {
            model: "gemini-helium",
            contents: &request.0,
            config: &request.1,
            timeout: None,
            deadline: Instant::now() + Duration::from_mins(2),
        })
        .await;
    result.expect("response");
    let seen = server
        .requests(":streamGenerateContent")
        .pop()
        .expect("request");
    assert_eq!(seen.text(), fixture_body("period"));
    assert_eq!(seen.header("x-server-timeout"), Some("120"));
}

#[tokio::test]
async fn continuation_hops_resend_the_request_with_the_token_and_sum_usage() {
    let first = r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"{\"items\":"}]},"finishReason":"CONTINUATION","continuationToken":"aG9wLTE="}],"usageMetadata":{"promptTokenCount":1000,"candidatesTokenCount":5,"thoughtsTokenCount":7}}"#;
    let second = r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"[]}"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":1010,"candidatesTokenCount":3,"thoughtsTokenCount":2}}"#;
    let server = stream_server(vec![vec![first.to_owned()], vec![second.to_owned()]]).await;
    let vertex = fixture::vertex(&server.url);
    let (_, _, matching) = stages();
    let request = requests::match_request(&matching, "MATCH PROMPT");
    let (result, spent) = call(&vertex, &matching.model, &request, Some(matching.timeout())).await;
    assert_eq!(
        result.expect("response").content().as_deref(),
        Some(r#"{"items":[]}"#)
    );
    assert_eq!(
        spent,
        Usage {
            model: matching.model.clone(),
            prompt: 2010,
            cached: 0,
            tool_use_prompt: 0,
            thoughts: 9,
            output: 8
        }
    );
    let seen = server.requests(":streamGenerateContent");
    assert_eq!(seen[0].text(), fixture_body("continuation_first"));
    assert_eq!(seen[1].text(), fixture_body("continuation_second"));
}

#[tokio::test]
async fn a_repeated_continuation_token_ends_as_an_incomplete_stream() {
    let hop = r#"{"candidates":[{"content":{"parts":[{"text":"{"}]},"finishReason":"CONTINUATION","continuationToken":"aG9wLTE="}]}"#;
    let server = stream_server(vec![
        vec![hop.to_owned()],
        vec![hop.to_owned()],
        vec![hop.to_owned()],
    ])
    .await;
    let vertex = fixture::vertex(&server.url);
    let (_, _, matching) = stages();
    let request = requests::match_request(&matching, "p");
    let (result, _) = call(&vertex, &matching.model, &request, None).await;
    assert_matches!(result, Err(VertexError::Incomplete));
    assert_eq!(server.requests(":streamGenerateContent").len(), 2);
}

#[tokio::test]
async fn streams_without_a_terminal_reason_are_incomplete_and_other_reasons_drop_content() {
    let partial = r#"{"candidates":[{"content":{"parts":[{"text":"{\"items\":["}]}}]}"#;
    let safety = r#"{"candidates":[{"finishReason":"SAFETY"}],"usageMetadata":{"promptTokenCount":1200,"candidatesTokenCount":3}}"#;
    let server = stream_server(vec![
        vec![partial.to_owned()],
        vec![partial.to_owned(), safety.to_owned()],
    ])
    .await;
    let vertex = fixture::vertex(&server.url);
    let (_, _, matching) = stages();
    let request = requests::match_request(&matching, "p");
    let (result, _) = call(&vertex, &matching.model, &request, None).await;
    assert_matches!(result, Err(VertexError::Incomplete));
    let (result, spent) = call(&vertex, &matching.model, &request, None).await;
    let response = result.expect("response");
    assert_eq!(response.content(), None);
    assert_eq!(
        response.empty_reason(),
        "finish reason SAFETY; thoughts 0 tokens, output 3 tokens"
    );
    assert_eq!(spent.prompt, 1200);
}

#[tokio::test]
async fn api_errors_keep_code_and_status_and_spend_nothing() {
    let server = serve(|seen| {
        fixture::token_reply(seen).unwrap_or_else(|| {
            Reply::json(
                429,
                r#"{"error":{"code":429,"message":"quota","status":"RESOURCE_EXHAUSTED"}}"#,
            )
        })
    })
    .await;
    let vertex = fixture::vertex(&server.url);
    let (_, _, matching) = stages();
    let request = requests::match_request(&matching, "p");
    let (result, spent) = call(&vertex, &matching.model, &request, None).await;
    let error = result.expect_err("429");
    assert_eq!(error.api_code(), Some(429));
    assert!(error.retryable());
    assert!(!error.to_string().contains("quota"));
    assert!(spent.is_empty());
}

#[tokio::test]
async fn the_stage_timeout_cancels_a_stalled_stream() {
    let server = serve(|seen| {
        fixture::token_reply(seen)
            .unwrap_or_else(|| Reply::events(&["{}"]).delayed(Duration::from_secs(5)))
    })
    .await;
    let vertex = fixture::vertex(&server.url);
    let (_, _, matching) = stages();
    let request = requests::match_request(&matching, "p");
    let (result, _) = call(
        &vertex,
        &matching.model,
        &request,
        Some(Duration::from_millis(200)),
    )
    .await;
    assert_matches!(result, Err(VertexError::Timeout));
}

#[test]
fn base_urls_follow_genai() {
    assert_eq!(
        base_url("global", None),
        "https://aiplatform.googleapis.com/"
    );
    assert_eq!(
        base_url("us", None),
        "https://aiplatform.us.rep.googleapis.com/"
    );
    assert_eq!(
        base_url("asia-northeast3", None),
        "https://asia-northeast3-aiplatform.googleapis.com/"
    );
    assert_eq!(base_url("global", Some("http://proxy/")), "http://proxy/");
    let _ = ThinkingLevel::Low;
}

async fn streamed_body(body: String) -> Result<Response, VertexError> {
    let server = serve(move |seen| {
        fixture::token_reply(seen).unwrap_or_else(|| Reply {
            status: 200,
            content_type: "text/event-stream",
            body: body.as_bytes().to_vec(),
            delay: Duration::ZERO,
        })
    })
    .await;
    let vertex = fixture::vertex(&server.url);
    let (_, _, matching) = stages();
    let request = requests::match_request(&matching, "p");
    call(&vertex, &matching.model, &request, None).await.0
}

#[tokio::test]
async fn comments_event_fields_and_multiline_data_follow_the_sse_format() {
    let value: serde_json::Value = serde_json::from_str(&stop("[]}")).expect("json");
    let pretty = serde_json::to_string_pretty(&value).expect("pretty");
    let mut data = String::new();
    for line in pretty.lines() {
        data.push_str("data: ");
        data.push_str(line);
        data.push('\n');
    }
    let first = serde_json::json!({
        "candidates": [{"content": {"role": "model", "parts": [{"text": "{\"items\":"}]}}],
    });
    let body = format!(": keep-alive\n\nevent: message\nid: 1\ndata: {first}\n\n{data}\n");
    assert_eq!(
        streamed_body(body)
            .await
            .expect("response")
            .content()
            .as_deref(),
        Some(r#"{"items":[]}"#)
    );
}

#[tokio::test]
async fn a_thought_only_answer_has_no_content() {
    let chunk = serde_json::json!({
        "candidates": [{
            "content": {"role": "model", "parts": [{"text": "thinking", "thought": true}]},
            "finishReason": "STOP",
        }],
    });
    let response = streamed_body(format!("data: {chunk}\n\n"))
        .await
        .expect("response");
    assert_eq!(response.content(), None);
}

#[tokio::test]
async fn an_api_error_without_a_code_keeps_the_http_status() {
    let server = serve(|seen| {
        fixture::token_reply(seen).unwrap_or_else(|| {
            Reply::json(
                503,
                r#"{"error":{"message":"busy","status":"UNAVAILABLE"}}"#,
            )
        })
    })
    .await;
    let vertex = fixture::vertex(&server.url);
    let (_, _, matching) = stages();
    let request = requests::match_request(&matching, "p");
    let (result, _) = call(&vertex, &matching.model, &request, None).await;
    assert_eq!(result.expect_err("503").api_code(), Some(503));
}

#[tokio::test]
async fn mixed_sse_delimiters_split_at_the_earliest_boundary() {
    let first = serde_json::json!({
        "candidates": [{"content": {"role": "model", "parts": [{"text": "{\"items\":"}]}}],
    })
    .to_string();
    let second = stop("[]}");
    let body = format!("data: {first}\r\n\r\ndata: {second}\n\n");
    let server = serve(move |seen| {
        fixture::token_reply(seen).unwrap_or_else(|| Reply {
            status: 200,
            content_type: "text/event-stream",
            body: body.as_bytes().to_vec(),
            delay: Duration::ZERO,
        })
    })
    .await;
    let vertex = fixture::vertex(&server.url);
    let (_, _, matching) = stages();
    let request = requests::match_request(&matching, "p");
    let (result, _) = call(&vertex, &matching.model, &request, None).await;
    assert_eq!(
        result.expect("response").content().as_deref(),
        Some(r#"{"items":[]}"#)
    );
}

#[tokio::test]
async fn alternating_continuation_tokens_stop_as_incomplete() {
    let hop_one = r#"{"candidates":[{"content":{"parts":[{"text":"{"}]},"finishReason":"CONTINUATION","continuationToken":"hop-1"}]}"#;
    let hop_two = r#"{"candidates":[{"content":{"parts":[{"text":"\"a\":"}]},"finishReason":"CONTINUATION","continuationToken":"hop-2"}]}"#;
    let server = stream_server(vec![
        vec![hop_one.to_owned()],
        vec![hop_two.to_owned()],
        vec![hop_one.to_owned()],
    ])
    .await;
    let vertex = fixture::vertex(&server.url);
    let (_, _, matching) = stages();
    let request = requests::match_request(&matching, "p");
    let (result, _) = call(&vertex, &matching.model, &request, None).await;
    assert_matches!(result, Err(VertexError::Incomplete));
    assert_eq!(server.requests(":streamGenerateContent").len(), 3);
}

#[tokio::test]
async fn a_token_limited_answer_has_no_content_and_names_the_limit() {
    let event = serde_json::json!({
        "candidates": [{"content": {"parts": [{"text": "{\"rows\":[{"}]}, "finishReason": "MAX_TOKENS"}],
        "usageMetadata": {"candidatesTokenCount": 40, "thoughtsTokenCount": 7},
    });
    let response = streamed_body(format!("data: {event}\n\n"))
        .await
        .expect("response");
    assert_eq!(response.content(), None);
    assert_eq!(
        response.empty_reason(),
        "finish reason MAX_TOKENS; thoughts 7 tokens, output 40 tokens"
    );
}

#[test]
fn only_transient_client_errors_are_retried() {
    let retried = |code| {
        VertexError::Api(ApiError {
            code,
            ..ApiError::default()
        })
        .retryable()
    };
    for code in [408, 409, 429, 499, 500, 503] {
        assert!(retried(code), "{code}");
    }
    for code in [400, 401, 403, 404, 413, 422] {
        assert!(!retried(code), "{code}");
    }
    assert!(VertexError::Timeout.retryable());
}

#[tokio::test]
async fn a_stream_of_small_events_has_a_total_size_limit() {
    let comment = format!(":{}\n\n", "x".repeat(64 << 10));
    let answer = serde_json::json!({
        "candidates": [{"content": {"parts": [{"text": "[]"}]}, "finishReason": "STOP"}],
    });
    let stream = |size: usize| {
        let body = comment.repeat(size / comment.len());
        streamed_body(format!("{body}data: {answer}\n\n"))
    };
    let allowed = stream(stream::LIMITS.stream_bytes / 2).await;
    assert_eq!(allowed.expect("response").content().as_deref(), Some("[]"));
    let refused = stream(stream::LIMITS.stream_bytes + (1 << 20)).await;
    std::assert_matches!(refused, Err(VertexError::TooLarge));
}

#[tokio::test]
async fn oversized_event_chunk_is_rejected() {
    let payload = vec![b'a'; stream::LIMITS.event_bytes + 1];
    let server = serve(move |seen| {
        fixture::token_reply(seen).unwrap_or_else(|| Reply {
            status: 200,
            content_type: "text/event-stream",
            body: payload.clone(),
            delay: Duration::ZERO,
        })
    })
    .await;
    let vertex = fixture::vertex(&server.url);
    let (_, _, matching) = stages();
    let request = requests::match_request(&matching, "p");
    let (result, _) = call(&vertex, &matching.model, &request, None).await;
    assert_matches!(result, Err(VertexError::InvalidChunk));
}

#[tokio::test]
async fn cached_tokens_merge_across_chunks_and_sum_across_continuation_hops() {
    let hop1_a = r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"{\"items\":"}]}}],"usageMetadata":{"promptTokenCount":5000,"cachedContentTokenCount":4200}}"#;
    let hop1_b = r#"{"candidates":[{"finishReason":"CONTINUATION","continuationToken":"hop-cache"}],"usageMetadata":{"candidatesTokenCount":10,"thoughtsTokenCount":6}}"#;
    let hop2 = r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"[]}"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":5100,"cachedContentTokenCount":4300,"candidatesTokenCount":8,"thoughtsTokenCount":4}}"#;
    let server = stream_server(vec![
        vec![hop1_a.to_owned(), hop1_b.to_owned()],
        vec![hop2.to_owned()],
    ])
    .await;
    let vertex = fixture::vertex(&server.url);
    let (_, _, matching) = stages();
    let request = requests::match_request(&matching, "p");
    let (result, spent) = call(&vertex, &matching.model, &request, None).await;
    let response = result.expect("response");
    assert_eq!(response.content().as_deref(), Some(r#"{"items":[]}"#));
    assert_eq!(
        spent,
        Usage {
            model: matching.model.clone(),
            prompt: 10_100,
            cached: 8_500,
            tool_use_prompt: 0,
            thoughts: 10,
            output: 18,
        }
    );
    assert_eq!(
        response.usage,
        Some(stream::Tokens {
            prompt: 10_100,
            cached: 8_500,
            candidates: 18,
            thoughts: 10,
        })
    );
}

#[test]
fn gemini_4_models_omit_temperature_while_other_models_keep_it() {
    let stage = |model: &str| RowStageConfig {
        model: model.to_owned(),
        thinking_level: ThinkingLevel::Low,
        temperature: Some(0.3),
        timeout_seconds: 180,
    };
    for model in ["gemini-helium", "gemini-4-neon", "gemini-4-carbon"] {
        let cfg = stage(model);
        let (_, extract_cfg) = requests::extract_request(&cfg, &image(), "p");
        let (_, translate_cfg) = requests::translate_request(&cfg, "p");
        let (_, match_cfg) = requests::match_request(&cfg, "p");
        assert_eq!(extract_cfg.temperature, None, "{model}");
        assert_eq!(translate_cfg.temperature, None, "{model}");
        assert_eq!(match_cfg.temperature, None, "{model}");
        let encoded = String::from_utf8(request::encode(&[], &match_cfg, None)).expect("utf8");
        assert!(!encoded.contains("temperature"), "{model}: {encoded}");
    }
    let legacy = stage("gemini-2.5-pro");
    let (_, match_cfg) = requests::match_request(&legacy, "p");
    assert_eq!(match_cfg.temperature, Some(0.3));
    let encoded = String::from_utf8(request::encode(&[], &match_cfg, None)).expect("utf8");
    assert!(encoded.contains("\"temperature\":0.3"), "{encoded}");
}

#[tokio::test]
async fn continuation_hop_usage_saturates_instead_of_overflowing() {
    let hop1 = serde_json::json!({
        "candidates": [{"content": {"role": "model", "parts": [{"text": "{\"items\":"}]}, "finishReason": "CONTINUATION", "continuationToken": "hop-sat"}],
        "usageMetadata": {
            "promptTokenCount": i32::MAX - 5,
            "cachedContentTokenCount": i32::MAX - 3,
            "candidatesTokenCount": i32::MAX - 2,
            "thoughtsTokenCount": i32::MAX - 1,
            "toolUsePromptTokenCount": i32::MAX - 4
        }
    })
    .to_string();
    let hop2 = serde_json::json!({
        "candidates": [{"content": {"role": "model", "parts": [{"text": "[]}"}]}, "finishReason": "STOP"}],
        "usageMetadata": {
            "promptTokenCount": 100,
            "cachedContentTokenCount": 100,
            "candidatesTokenCount": 100,
            "thoughtsTokenCount": 100,
            "toolUsePromptTokenCount": 100
        }
    })
    .to_string();
    let server = stream_server(vec![vec![hop1], vec![hop2]]).await;
    let vertex = fixture::vertex(&server.url);
    let (_, _, matching) = stages();
    let request = requests::match_request(&matching, "p");
    let (result, spent) = call(&vertex, &matching.model, &request, None).await;
    let response = result.expect("response");
    assert_eq!(
        spent,
        Usage {
            model: matching.model.clone(),
            prompt: i32::MAX,
            cached: i32::MAX,
            tool_use_prompt: i32::MAX,
            thoughts: i32::MAX,
            output: i32::MAX,
        }
    );
    assert_eq!(
        response.usage,
        Some(stream::Tokens {
            prompt: i32::MAX,
            cached: i32::MAX,
            candidates: i32::MAX,
            thoughts: i32::MAX,
        })
    );
}
