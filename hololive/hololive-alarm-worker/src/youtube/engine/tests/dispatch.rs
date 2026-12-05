use std::time::Duration;

use hololive_shared::contracts::youtube::OutboxKind;

use super::iris::Reply;
use super::{Fixture, community, config};

const RATE_LIMITED: &str = r#"{"message":"slow down"}"#;
const REJECTED: &str = r#"{"message":"bad request"}"#;
const PRE_HANDOFF: &str = r#"{"message":"x","code":"CLIENT_REQUEST_ID_FAILED"}"#;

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

    fx.engine.revive_once().await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:PENDING"]);
    fx.retry_now(outbox).await;
    fx.process().await;
    assert_eq!(fx.deliveries(outbox).await, ["room-a:SENT"]);
    assert_eq!(fx.outbox_status(outbox).await, "SENT");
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
