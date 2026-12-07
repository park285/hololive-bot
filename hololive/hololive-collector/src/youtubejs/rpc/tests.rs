use std::num::NonZeroU64;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::time::{Instant, timeout};

use super::{Debt, Rpc};
use crate::youtubejs::testkit::{Answer, Stub, serve};
use crate::youtubejs::{
    ChannelLiveCheckRequest, ChannelRequest, CommunityRequest, DEFAULT_RESPONSE_BODY_LIMIT,
    HelperSocket, RateLimiter, VideoLiveCheckRequest,
};

const SECOND: Duration = Duration::from_secs(1);
const LIVE_QUERY: &str = r#"{"channel_id":"UC_TEST","source":"streams","statuses":["ENDED","LIVE","UPCOMING"],"exhausted":true,"access_restricted":false,"page_count":1}"#;
const DRIFT: &str = r#"{"protocol_version":1,"error":{"code":"parser_drift","class":"DATA_CONTRACT","retry":{"kind":"default"},"message":"drift"}"#;

fn channel_body(lookups: u32) -> String {
    format!(
        r#"{{"protocol_version":1,"live_sessions":[],"profile":{{}},"photo":[],"page_count":1,"exhausted":true,"continuity":"NOT_APPLICABLE","termination_reason":"exhausted","schedule_lookups":{lookups},"live_query":{LIVE_QUERY}}}"#
    )
}

fn drift(lookups: Option<u32>) -> String {
    lookups.map_or_else(
        || format!("{DRIFT}}}"),
        |lookups| format!(r#"{DRIFT},"schedule_lookups":{lookups}}}"#),
    )
}

fn rpc(stub: &Stub, limiter: Option<Arc<RateLimiter>>) -> Rpc {
    HelperSocket::new(&stub.socket, SECOND * 5, SECOND).rpc(limiter, DEFAULT_RESPONSE_BODY_LIMIT)
}

fn limited() -> Arc<RateLimiter> {
    Arc::new(RateLimiter::new(Duration::from_millis(1)))
}

fn community() -> CommunityRequest {
    CommunityRequest {
        channel_id: "UC_TEST".to_owned(),
        max_results: 10,
        max_pages: 1,
        max_success_response_bytes: None,
    }
}

#[tokio::test]
async fn community_posts_decode_and_take_their_published_text() {
    let stub = serve(|_, _| {
        Answer::Json(200, r#"{"protocol_version":1,"posts":[{"postId":"post-1","authorId":"UC_TEST","publishedText":"2026-04-10T10:11:12+09:00","likeCount":1200}],"page_count":1,"exhausted":true,"continuity":"CONTIGUOUS","termination_reason":"exhausted"}"#.to_owned())
    });
    let result = rpc(&stub, None)
        .fetch_community(&community())
        .await
        .expect("community");
    let post = result.posts[0].as_ref().expect("post");
    assert_eq!(post.post_id, "post-1");
    assert_eq!(
        post.published_at.expect("published").to_string(),
        "2026-04-10T01:11:12Z"
    );
    let requests = stub.requests();
    assert_eq!(
        (requests[0].method.as_str(), requests[0].path.as_str()),
        ("POST", "/v1/community")
    );
    assert_eq!(
        requests[0].body,
        r#"{"protocol_version":1,"channel_id":"UC_TEST","max_results":10,"max_pages":1,"max_success_response_bytes":1048576}"#
    );
}

#[tokio::test]
async fn helper_failures_keep_their_tuple_and_retry() {
    let stub = serve(|_, _| {
        Answer::Json(429, r#"{"protocol_version":1,"error":{"code":"cooldown","class":"COOLDOWN","retry":{"kind":"after","after_ms":30000},"message":"limited"}}"#.to_owned())
    });
    let error = rpc(&stub, None)
        .fetch_community(&community())
        .await
        .expect_err("cooldown");
    assert_eq!(error.code().as_str(), "cooldown");
    assert_eq!(error.retry().delay(), Some(SECOND * 30));
}

#[tokio::test]
async fn malformed_replies_are_protocol_mismatches() {
    let cases = [
        Answer::Json(200, r#"{"protocol_version":1,"error":{"code":"collection_failed","class":"TRANSIENT","retry":{"kind":"default"},"message":"failed"}}"#.to_owned()),
        Answer::Json(503, drift(None)),
        Answer::Typed(200, "text/html", "<html>".to_owned()),
        Answer::Json(502, "x".repeat((8 << 10) + 1)),
    ];
    for answer in cases {
        let answer = Arc::new(std::sync::Mutex::new(Some(answer)));
        let stub = serve(move |_, _| answer.lock().expect("answer").take().expect("one reply"));
        let error = rpc(&stub, None)
            .fetch_community(&community())
            .await
            .expect_err("mismatch");
        assert_eq!(error.code().as_str(), "helper_protocol_mismatch", "{error}");
        assert!(!error.to_string().contains(&"x".repeat(128)), "{error}");
    }
}

#[tokio::test]
async fn oversized_success_is_a_resource_limit() {
    let stub = serve(|_, _| {
        Answer::Json(
            200,
            format!(
                r#"{{"protocol_version":1,"video_id":"{}"}}"#,
                "v".repeat(4096)
            ),
        )
    });
    let request = VideoLiveCheckRequest {
        video_id: "v".to_owned(),
        max_success_response_bytes: NonZeroU64::new(1 << 20),
    };
    let error = rpc(&stub, None)
        .fetch_video_live_check(&request)
        .await
        .expect_err("too large");
    assert_eq!(
        (error.code().as_str(), error.class().as_str()),
        ("response_too_large", "RESOURCE_LIMIT")
    );
}

#[tokio::test]
async fn live_checks_send_the_bounded_budget_and_keep_absent_facts() {
    let stub = serve(|path, _| {
        Answer::Json(
            200,
            if path == "/v1/channel_live_check" {
                r#"{"protocol_version":1,"channel_id":"UC_TEST","outcome":"UPCOMING_VIDEO","selected_video_id":"upcoming-a","channel_identity_confirmed":true}"#.to_owned()
            } else {
                r#"{"protocol_version":1,"video_id":"ended-a","channel_id":"UC_TEST","identity_confirmed":true,"is_live_now":false,"is_private":false,"ended_at":"2026-09-01T11:00:00.000Z","availability":"PUBLIC","method":"player_public"}"#.to_owned()
            },
        )
    });
    let client = rpc(&stub, None);
    let channel = ChannelLiveCheckRequest {
        channel_id: "UC_TEST".to_owned(),
        max_success_response_bytes: NonZeroU64::new(1 << 20),
    };
    let checked = client
        .fetch_channel_live_check(&channel)
        .await
        .expect("channel");
    assert_eq!(checked.selected_video_id, "upcoming-a");
    let video = VideoLiveCheckRequest {
        video_id: "ended-a".to_owned(),
        max_success_response_bytes: None,
    };
    let video = client.fetch_video_live_check(&video).await.expect("video");
    assert_eq!((video.is_live, video.is_live_now), (None, Some(false)));
    for request in stub.requests() {
        assert!(
            request
                .body
                .ends_with(r#""max_success_response_bytes":4096}"#),
            "{}",
            request.body
        );
    }
}

#[tokio::test]
async fn channel_lookups_are_paid_through_the_limiter() {
    let stub = serve(|_, _| Answer::Json(200, channel_body(3)));
    let limiter = limited();
    let result = rpc(&stub, Some(Arc::clone(&limiter)))
        .fetch_channel(&ChannelRequest::live("UC_TEST", None))
        .await
        .expect("channel");
    assert_eq!(result.schedule_lookups, Some(3));
    assert_eq!(limiter.reservations(), 4);
    assert!(
        stub.requests()[0]
            .body
            .contains(r#""max_schedule_lookups":32"#)
    );
}

#[tokio::test]
async fn channel_lookups_are_paid_before_a_failure() {
    let stub = serve(|_, _| Answer::Json(422, drift(Some(2))));
    let limiter = limited();
    let error = rpc(&stub, Some(Arc::clone(&limiter)))
        .fetch_channel(&ChannelRequest::live("UC_TEST", None))
        .await
        .expect_err("drift");
    assert_eq!(error.code().as_str(), "parser_drift");
    assert_eq!(limiter.reservations(), 3);
}

#[tokio::test]
async fn lookups_outside_the_budget_are_rejected() {
    let live = serve(|_, _| Answer::Json(200, channel_body(33)));
    let limiter = limited();
    let error = rpc(&live, Some(Arc::clone(&limiter)))
        .fetch_channel(&ChannelRequest::live("UC_TEST", None))
        .await
        .expect_err("over budget");
    assert_eq!(error.code().as_str(), "helper_protocol_mismatch");
    let metadata = serve(|_, _| Answer::Json(200, channel_body(1)));
    let error = rpc(&metadata, None)
        .fetch_channel(&ChannelRequest::metadata("UC_TEST"))
        .await
        .expect_err("metadata lookups");
    assert_eq!(error.code().as_str(), "helper_protocol_mismatch");
    assert!(!metadata.requests()[0].body.contains("max_schedule_lookups"));
    let outside = serve(|_, _| Answer::Json(422, drift(Some(1))));
    let error = rpc(&outside, None)
        .fetch_community(&community())
        .await
        .expect_err("outside channel");
    assert_eq!(error.code().as_str(), "helper_protocol_mismatch");
}

async fn charged(socket: &Path) -> u64 {
    let limiter = limited();
    let client = HelperSocket::new(socket, SECOND, SECOND)
        .rpc(Some(Arc::clone(&limiter)), DEFAULT_RESPONSE_BODY_LIMIT);
    let result = client
        .fetch_channel(&ChannelRequest::live("UC_TEST", None))
        .await;
    assert!(result.is_err());
    limiter.reservations()
}

#[tokio::test]
async fn the_lookup_budget_is_charged_only_when_the_count_is_lost() {
    let reset = serve(|_, _| Answer::Reset);
    assert_eq!(charged(&reset.socket).await, 33);
    let invalid = serve(|_, _| Answer::Json(200, r#"{"protocol_version":1}"#.to_owned()));
    assert_eq!(charged(&invalid.socket).await, 33);
    let counted = serve(|_, _| Answer::Json(422, drift(None)));
    assert_eq!(charged(&counted.socket).await, 1);
    assert_eq!(
        charged(&counted.socket.with_file_name("missing.sock")).await,
        1
    );
}

#[tokio::test]
async fn only_live_requests_send_the_lease_slot() {
    let stub =
        serve(|_, _| Answer::Json(500, r#"{"protocol_version":1,"error_code":"x"}"#.to_owned()));
    let slot = "2026-11-06T01:00:00Z"
        .parse::<hololive_shared::rfc3339::Timestamp>()
        .ok();
    let client = rpc(&stub, None);
    assert!(
        client
            .fetch_channel(&ChannelRequest::live("UC_TEST", slot))
            .await
            .is_err()
    );
    assert!(
        client
            .fetch_channel(&ChannelRequest::metadata("UC_TEST"))
            .await
            .is_err()
    );
    let requests = stub.requests();
    assert!(
        requests[0]
            .body
            .contains(r#""scheduled_for":"2026-11-06T01:00:00Z""#)
    );
    assert!(!requests[1].body.contains("scheduled_for"));
}

#[tokio::test]
async fn slow_helpers_time_out() {
    let stub = serve(|_, _| Answer::Hang(SECOND * 5));
    let client = HelperSocket::new(&stub.socket, Duration::from_millis(50), SECOND)
        .rpc(None, DEFAULT_RESPONSE_BODY_LIMIT);
    let error = client
        .fetch_community(&community())
        .await
        .expect_err("timeout");
    assert_eq!(
        (error.code().as_str(), error.class().as_str()),
        ("collection_timeout", "TIMEOUT")
    );
}

#[tokio::test(start_paused = true)]
async fn canceled_lookup_payments_reserve_the_rest() {
    let limiter = RateLimiter::new(SECOND * 2);
    let start = Instant::now();
    limiter.wait().await;
    {
        let mut debt = Debt {
            limiter: Some(&limiter),
            remaining: 3,
        };
        assert!(timeout(SECOND * 3, debt.pay()).await.is_err());
        assert_eq!(debt.remaining, 2);
    }
    let resumed = Instant::now();
    limiter.wait().await;
    assert_eq!(resumed - start, SECOND * 3);
    assert_eq!(resumed.elapsed(), SECOND * 5);
}
