use std::time::Duration;

use hololive_db::postgres::Statement;
use hololive_model::contracts::youtube::OutboxKind;
use hololive_shared::kakaobot::Receipt;
use hololive_store::iris::{Prepared, Route, Sender};
use iris_client::Client;

use super::iris::{FakeIris, Reply};
use super::{Fixture, community, config};
use crate::youtube::engine::classify::{SendFailure, SendState};
use crate::youtube::store::ReviveCursor;

const RATE_LIMITED: &str = r#"{"message":"slow down"}"#;
const REJECTED: &str = r#"{"message":"bad request"}"#;
const PRE_HANDOFF: &str = r#"{"message":"x","code":"CLIENT_REQUEST_ID_FAILED"}"#;
const ROOM_NOT_JOINED: &str =
    r#"{"code":"CLIENT_REQUEST_ID_FAILED","reason":"room_not_joined","requestId":"reply-123"}"#;
const ALREADY_EXISTS: &str = r#"{"message":"x","code":"CLIENT_REQUEST_ID_ALREADY_EXISTS"}"#;
const RESUME: Statement =
    Statement::asset("DELETE FROM kakao_room_delivery_pauses WHERE room_id = $1");
const AGE_OUTBOX: Statement = Statement::asset(
    "UPDATE youtube_notification_outbox SET created_at = now() - INTERVAL '2 hours' WHERE id = $1",
);
const DELIVERY_ERROR: Statement =
    Statement::asset("SELECT error FROM youtube_notification_delivery WHERE outbox_id = $1");

#[tokio::test]
async fn same_room_same_kind_outboxes_go_out_as_one_grouped_message() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewShort).await;
    let first = fx.video(OutboxKind::NewShort, "shrtgrp0001", "one").await;
    let second = fx.video(OutboxKind::NewShort, "shrtgrp0002", "two").await;

    fx.process().await;

    assert_eq!(fx.deliveries(first).await, ["room-a:SENT"]);
    assert_eq!(fx.deliveries(second).await, ["room-a:SENT"]);
    let sent = fx.sent_to("room-a");
    assert_eq!(sent.len(), 1, "{sent:?}");
    for url in [
        "https://www.youtube.com/shorts/shrtgrp0001",
        "https://www.youtube.com/shorts/shrtgrp0002",
    ] {
        assert!(sent[0].contains(url), "{}", sent[0]);
    }
}

#[tokio::test]
async fn a_delivery_without_a_logical_identity_never_reaches_the_provider() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewShort).await;
    let outbox = fx.outbox(OutboxKind::NewShort, "shrtbad0001", "{}").await;

    fx.process().await;

    assert_eq!(fx.iris.sent(), []);
    assert_eq!(fx.deliveries(outbox).await, ["room-a:PENDING"]);
}

#[tokio::test]
async fn different_kinds_for_one_room_are_sent_separately() {
    let fx = Fixture::new().await;
    fx.subscribe_all("room-a", &[OutboxKind::NewShort, OutboxKind::CommunityPost])
        .await;
    let short = fx.video(OutboxKind::NewShort, "shrtsep0001", "short").await;
    let post = fx
        .outbox(
            OutboxKind::CommunityPost,
            "UgkxSEP0001",
            &community("UgkxSEP0001", "글"),
        )
        .await;

    fx.process().await;

    assert_eq!(fx.deliveries(short).await, ["room-a:SENT"]);
    assert_eq!(fx.deliveries(post).await, ["room-a:SENT"]);
    assert_eq!(fx.sent_to("room-a").len(), 2);
}

#[tokio::test]
async fn a_rate_limited_send_is_retried_and_then_delivered() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    fx.iris.script([Reply::Json(429, RATE_LIMITED)]);
    let outbox = fx.video(OutboxKind::NewVideo, "vidretry001", "retry").await;

    fx.process().await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:PENDING"]);
    assert_eq!(fx.outbox_status(outbox).await, "PENDING");

    fx.retry_now(outbox).await;
    fx.process().await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT"]);
    assert_eq!(fx.outbox_status(outbox).await, "SENT");
    let sent = fx.iris.sent();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].client_request_id, sent[1].client_request_id);
}

#[tokio::test]
async fn a_permanent_rejection_fails_the_row_and_revive_redelivers_it() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    fx.iris.script([Reply::Json(400, REJECTED)]);
    let outbox = fx
        .video(OutboxKind::NewVideo, "vidrevive01", "revive")
        .await;

    fx.process().await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:FAILED"]);
    assert_eq!(fx.outbox_status(outbox).await, "FAILED");

    fx.engine.revive_once(&mut ReviveCursor::default()).await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:PENDING"]);
    fx.retry_now(outbox).await;
    fx.process().await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT"]);
    assert_eq!(fx.outbox_status(outbox).await, "SENT");
}

#[tokio::test]
async fn confirmed_kakao_rejections_never_revive_a_failed_delivery() {
    for (status, response, reason) in [
        (
            400,
            r#"{"code":-879,"msg":"notifications off"}"#,
            "provider_permanent",
        ),
        (
            400,
            r#"{"code":-878,"msg":"invalid bubble"}"#,
            "provider_permanent",
        ),
        (
            400,
            r#"{"code":-401,"msg":"unauthorized"}"#,
            "provider_auth",
        ),
        (400, r#"{"code":-873,"msg":"invalid bot"}"#, "provider_auth"),
        (
            200,
            r#"{"totalCount":2,"sendCount":1,"errorCount":1}"#,
            "provider_permanent",
        ),
    ] {
        let fx = Fixture::new().await;
        fx.subscribe("kakao:group", OutboxKind::NewVideo).await;
        fx.iris.script([Reply::Json(status, response)]);
        let outbox = fx
            .video(OutboxKind::NewVideo, "vidkakao001", "official")
            .await;
        fx.process().await;
        assert_eq!(
            fx.deliveries(outbox).await,
            ["kakao:group:FAILED"],
            "{response}"
        );
        let stored: String = fx.scalar(&DELIVERY_ERROR, &[&outbox]).await;
        assert_eq!(stored, reason, "{response}");
        fx.engine.revive_once(&mut ReviveCursor::default()).await;
        assert_eq!(
            fx.deliveries(outbox).await,
            ["kakao:group:FAILED"],
            "{response}"
        );
        fx.retry_now(outbox).await;
        fx.process().await;
        assert_eq!(fx.iris.sent().len(), 1, "{response}");
    }
}

#[tokio::test]
async fn a_blocked_kakao_group_cannot_starve_other_failed_deliveries() {
    const FAILED: Statement = Statement::asset(
        "INSERT INTO youtube_notification_delivery (outbox_id, room_id, status, error, created_at)
         VALUES ($1, $2, 'FAILED', $3, date_trunc('day', now()))",
    );
    let mut settings = config();
    settings.batch_size = 1;
    let fx = Fixture::with(settings).await;
    let head = fx.outbox(OutboxKind::NewVideo, "video-0001", "{}").await;
    let alias = fx.outbox(OutboxKind::NewVideo, " video-0001 ", "{}").await;
    let other = fx.outbox(OutboxKind::NewVideo, "video-0002", "{}").await;
    for (outbox, room, error) in [
        (head, "kakao:group", "provider_rejected"),
        (alias, "kakao:group", "provider_auth"),
        (other, "room-a", "provider_rejected"),
    ] {
        fx.run(&FAILED, &[&outbox, &room, &error]).await;
    }
    let mut cursor = ReviveCursor::default();
    fx.engine.revive_once(&mut cursor).await;
    assert_eq!(fx.deliveries(other).await, ["room-a:FAILED"]);
    fx.engine.revive_once(&mut cursor).await;
    assert_eq!(fx.deliveries(other).await, ["room-a:PENDING"]);
    assert_eq!(fx.deliveries(head).await, ["kakao:group:FAILED"]);
    assert_eq!(fx.deliveries(alias).await, ["kakao:group:FAILED"]);
}

#[tokio::test]
async fn kakao_transient_failures_can_retry_but_unknown_results_stay_in_sending() {
    for (status, response, expected) in [
        (
            400,
            r#"{"code":-1,"msg":"internal"}"#,
            "kakao:group:PENDING",
        ),
        (429, r#"{"code":-10,"msg":"quota"}"#, "kakao:group:PENDING"),
        (200, "malformed", "kakao:group:SENDING"),
    ] {
        let fx = Fixture::new().await;
        fx.subscribe("kakao:group", OutboxKind::NewVideo).await;
        fx.iris.script([Reply::Json(status, response)]);
        let outbox = fx
            .video(OutboxKind::NewVideo, "vidkakao002", "official")
            .await;
        fx.process().await;
        fx.engine.revive_once(&mut ReviveCursor::default()).await;
        assert_eq!(fx.deliveries(outbox).await, [expected], "{response}");
        assert_eq!(fx.iris.sent().len(), 1);
    }
}

#[tokio::test]
async fn a_pre_handoff_conflict_reissues_a_new_client_request_id() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    fx.iris.script([Reply::Json(409, PRE_HANDOFF)]);
    let outbox = fx
        .video(OutboxKind::NewVideo, "vidreiss001", "reissue")
        .await;

    fx.process().await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:PENDING"]);
    fx.retry_now(outbox).await;
    fx.process().await;

    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT"]);
    let sent = fx.iris.sent();
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0].client_request_id, sent[1].client_request_id);
}

#[tokio::test]
async fn a_room_failure_after_lost_admission_never_splits_or_revives_the_group() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewShort).await;
    fx.iris.script([Reply::Json(409, ROOM_NOT_JOINED)]);
    let first = fx.video(OutboxKind::NewShort, "absent00123", "one").await;
    let second = fx.video(OutboxKind::NewShort, "absent00456", "two").await;
    fx.process().await;
    let paused = Statement::asset(
        "SELECT EXISTS(SELECT 1 FROM kakao_room_delivery_pauses WHERE room_id='room-a' AND reason='room_not_joined')",
    );
    assert!(fx.scalar::<bool>(&paused, &[]).await);
    fx.run(&RESUME, &[&"room-a"]).await;
    fx.engine.revive_once(&mut ReviveCursor::default()).await;
    for id in [first, second] {
        assert_eq!(fx.deliveries(id).await, ["room-a:FAILED"]);
        assert!(
            fx.scalar::<String>(&DELIVERY_ERROR, &[&id])
                .await
                .starts_with("handoff_room_not_joined:")
        );
    }
    assert_eq!(fx.iris.sent().len(), 1);
}

#[tokio::test]
async fn gateway_errors_hold_the_frozen_group_for_stale_quarantine() {
    for status in [502, 503] {
        let fx = Fixture::new().await;
        fx.subscribe("room-a", OutboxKind::NewShort).await;
        fx.iris.script([Reply::Json(status, REJECTED)]);
        let first = fx.video(OutboxKind::NewShort, "unknow00123", "one").await;
        let second = fx.video(OutboxKind::NewShort, "unknow00456", "two").await;
        fx.process().await;
        fx.process().await;
        for id in [first, second] {
            assert_eq!(fx.deliveries(id).await, ["room-a:SENDING"]);
        }
        assert_eq!(fx.iris.sent().len(), 1);
    }
}

async fn answered(room: &str, reply: Reply) -> SendState {
    let iris = FakeIris::start().await;
    iris.script([reply]);
    let sent = Sender::<Client>::new(iris.client(), None)
        .with_kakao(Some(iris.kakao()))
        .send(
            room,
            &Prepared {
                route: Route::Text,
                body: "hello".to_owned(),
            },
            "hololive-outbox:state",
        )
        .await;
    match sent {
        Ok(request_id) => SendState::admitted(&request_id),
        Err(error) => SendFailure::Provider(error).state(),
    }
}

#[tokio::test]
async fn a_refused_send_counts_as_unsent_only_when_nothing_can_have_arrived() {
    for (room, reply, want) in [
        ("room-a", Reply::Accept, SendState::Accepted),
        ("room-a", Reply::Json(400, REJECTED), SendState::NotSent),
        ("room-a", Reply::Json(429, RATE_LIMITED), SendState::NotSent),
        ("room-a", Reply::Json(409, PRE_HANDOFF), SendState::NotSent),
        (
            "room-a",
            Reply::Json(409, ROOM_NOT_JOINED),
            SendState::NotSent,
        ),
        (
            "room-a",
            Reply::Json(409, ALREADY_EXISTS),
            SendState::Uncertain,
        ),
        ("room-a", Reply::Json(409, REJECTED), SendState::Uncertain),
        ("room-a", Reply::Json(500, REJECTED), SendState::Uncertain),
        (
            "kakao:group",
            Reply::Json(400, r#"{"code":-879,"msg":"notifications off"}"#),
            SendState::NotSent,
        ),
        (
            "kakao:group",
            Reply::Json(200, r#"{"totalCount":2,"sendCount":1,"errorCount":1}"#),
            SendState::Uncertain,
        ),
        (
            "kakao:group",
            Reply::Json(200, r#"{"totalCount":2,"sendCount":0,"errorCount":2}"#),
            SendState::NotSent,
        ),
        (
            "kakao:group",
            Reply::Json(200, "malformed"),
            SendState::Uncertain,
        ),
    ] {
        assert_eq!(answered(room, reply).await, want, "{room} {reply:?}");
    }
    let absent = Receipt::BotNotInRoom.request_id("hololive-outbox:state");
    assert_eq!(SendState::admitted(&absent), SendState::NotSent);
    let stalled = SendFailure::TimedOut(Duration::from_secs(5));
    assert_eq!(stalled.state(), SendState::Uncertain);
}

#[tokio::test]
async fn a_rejected_grouped_send_falls_back_to_individual_messages() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewShort).await;
    fx.iris.script([Reply::Json(400, REJECTED)]);
    let first = fx.video(OutboxKind::NewShort, "shrtfb00001", "one").await;
    let second = fx.video(OutboxKind::NewShort, "shrtfb00002", "two").await;

    fx.process().await;

    assert_eq!(fx.deliveries(first).await, ["room-a:SENT"]);
    assert_eq!(fx.deliveries(second).await, ["room-a:SENT"]);
    let sent = fx.sent_to("room-a");
    assert_eq!(sent.len(), 3, "{sent:?}");
    let mentions = |message: &String| {
        ["shrtfb00001", "shrtfb00002"]
            .into_iter()
            .filter(|id| message.contains(id))
            .count()
    };
    assert_eq!(sent.iter().map(mentions).collect::<Vec<_>>(), [2, 1, 1]);
}

#[tokio::test]
async fn an_unanswered_send_is_held_in_sending_for_stale_quarantine() {
    let mut settings = config();
    settings.send_timeout = Duration::from_millis(300);
    let fx = Fixture::with(settings).await;
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    fx.iris.script([Reply::Stall(Duration::from_secs(2))]);
    let outbox = fx.video(OutboxKind::NewVideo, "vidstall001", "stall").await;

    fx.process().await;

    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENDING"]);
    assert_eq!(fx.outbox_status(outbox).await, "PENDING");
}

#[tokio::test]
async fn a_room_paused_after_fanout_waits_until_it_resumes() {
    let fx = Fixture::new().await;
    fx.subscribe("room-a", OutboxKind::NewVideo).await;
    fx.iris.script([Reply::Json(429, RATE_LIMITED)]);
    let outbox = fx.video(OutboxKind::NewVideo, "vidpause001", "pause").await;
    fx.process().await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:PENDING"]);

    fx.pause("room-a").await;
    fx.retry_now(outbox).await;
    fx.process().await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:PENDING"]);
    assert_eq!(fx.iris.sent().len(), 1);

    fx.run(&RESUME, &[&"room-a"]).await;
    fx.process().await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT"]);
    assert_eq!(fx.iris.sent().len(), 2);
}

async fn rate_limited_group(fx: &Fixture, first: &str, second: &str) -> (i64, i64) {
    fx.subscribe("room-a", OutboxKind::NewShort).await;
    fx.iris.script([Reply::Json(429, RATE_LIMITED)]);
    let first = fx.video(OutboxKind::NewShort, first, "first").await;
    let second = fx.video(OutboxKind::NewShort, second, "second").await;
    fx.process().await;
    let pending = vec!["room-a:PENDING".to_owned()];
    assert_eq!(
        (
            fx.deliveries(first).await,
            fx.deliveries(second).await,
            fx.iris.sent().len()
        ),
        (pending.clone(), pending, 1)
    );
    (first, second)
}

async fn survivor_is_sent_alone(fx: &Fixture, stale: i64, fresh: i64, fresh_id: &str) {
    fx.run(&AGE_OUTBOX, &[&stale]).await;
    fx.engine.aggregate_once().await;
    fx.retry_now(fresh).await;
    fx.process().await;
    let sent = fx.iris.sent();
    let resent = sent.last().expect("resent message");
    let observed = (
        fx.deliveries(fresh).await,
        sent.len(),
        sent[0].client_request_id == resent.client_request_id,
        resent.data.contains(fresh_id),
        resent.data.matches("youtube.com/shorts/").count(),
    );
    assert_eq!(
        observed,
        (vec!["room-a:SENT".to_owned()], 2, false, true, 1),
        "{sent:?}"
    );
}

#[tokio::test]
async fn a_rate_limited_group_can_still_fall_back_after_a_confirmed_rejection() {
    let fx = Fixture::new().await;
    let (first, second) = rate_limited_group(&fx, "shrtfb00001", "shrtfb00002").await;
    fx.retry_now(first).await;
    fx.retry_now(second).await;
    fx.iris.script([Reply::Json(400, REJECTED)]);
    fx.process().await;
    assert_eq!(fx.deliveries(first).await, ["room-a:SENT"]);
    assert_eq!(fx.deliveries(second).await, ["room-a:SENT"]);
    let sent = fx.iris.sent();
    assert_eq!(sent.len(), 4);
    assert_eq!(sent[0].client_request_id, sent[1].client_request_id);
    assert_eq!(sent[0].data, sent[1].data);
    assert_ne!(sent[2].client_request_id, sent[3].client_request_id);
    for id in ["shrtfb00001", "shrtfb00002"] {
        assert_eq!(
            sent[2..]
                .iter()
                .filter(|entry| entry.data.contains(id))
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn a_grouped_retry_still_delivers_its_fresh_member_after_another_expires() {
    let fx = Fixture::new().await;
    let (stale, fresh) = rate_limited_group(&fx, "shrtexp0001", "shrtexp0002").await;
    survivor_is_sent_alone(&fx, stale, fresh, "shrtexp0002").await;
}

#[tokio::test]
async fn a_grouped_retry_still_delivers_its_leading_member_after_a_later_one_expires() {
    let fx = Fixture::new().await;
    let (fresh, stale) = rate_limited_group(&fx, "shrtexp0003", "shrtexp0004").await;
    survivor_is_sent_alone(&fx, stale, fresh, "shrtexp0003").await;
}

#[tokio::test]
async fn a_grouped_retry_waits_for_every_member_to_be_due() {
    let fx = Fixture::new().await;
    let (first, second) = rate_limited_group(&fx, "shrtwait001", "shrtwait002").await;
    fx.retry_now(first).await;
    fx.engine.aggregate_once().await;
    fx.process().await;
    assert_eq!(fx.deliveries(first).await, ["room-a:PENDING"]);
    assert_eq!(fx.iris.sent().len(), 1);

    fx.retry_now(second).await;
    fx.process().await;
    assert_eq!(fx.deliveries(first).await, ["room-a:SENT"]);
    assert_eq!(fx.deliveries(second).await, ["room-a:SENT"]);
    let sent = fx.iris.sent();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0].client_request_id, sent[1].client_request_id);
}
