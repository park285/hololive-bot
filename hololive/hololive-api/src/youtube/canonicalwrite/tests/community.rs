use std::time::{Duration, SystemTime};

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres::Statement;

use super::{
    AlarmStateRow, COUNT_POSTS, Fixture, Seed, at, community_post, post, tracked, watermark,
};
use crate::youtube::canonicalwrite::{CommunityBatch, PayloadProblem, Subject, WriteError};
use crate::youtube::model::{CommunityPost, Notification, Payload, WatermarkType};

const POST_VERSION: Statement = Statement::asset(
    "SELECT ctid::text, last_seen_at, published_at, like_count FROM youtube_community_posts WHERE post_id = $1",
);

type PostVersion = (String, SystemTime, Option<SystemTime>, i64);

async fn version(fixture: &Fixture, post_id: &str) -> PostVersion {
    let rows = fixture.rows(&POST_VERSION, &[&post_id]).await;
    (
        rows[0].get(0),
        rows[0].get(1),
        rows[0].get(2),
        rows[0].get(3),
    )
}

fn batch(posts: Vec<CommunityPost>, notifications: Vec<Notification>) -> CommunityBatch {
    CommunityBatch {
        posts,
        notifications,
        watermark: Some(watermark(WatermarkType::CommunityPost, "post-1")),
        ..CommunityBatch::default()
    }
}

fn published() -> SystemTime {
    at("2026-04-10T01:11:12Z")
}

fn with_tracking(post: &CommunityPost, detected: SystemTime) -> CommunityBatch {
    CommunityBatch {
        tracking: vec![tracked(
            OutboxKind::CommunityPost,
            &post.post_id,
            post.published_at,
            detected,
        )],
        ..batch(
            vec![post.clone()],
            vec![community_post(post, &post.post_id)],
        )
    }
}

#[tokio::test]
async fn a_new_post_writes_outbox_tracking_alarm_state_source_post_and_watermark() {
    let fixture = Fixture::new().await;
    let detected = published() + Duration::from_secs(20);
    let fresh = post("post-1", Some(published()), 10);
    fixture
        .community(with_tracking(&fresh, detected))
        .await
        .expect("persist");

    let outbox = fixture.outbox().await;
    assert_eq!(outbox.len(), 1);
    assert_eq!(
        (outbox[0].kind.as_str(), outbox[0].content_id.as_str()),
        ("COMMUNITY_POST", "post-1")
    );
    assert_eq!(
        (outbox[0].status.as_str(), outbox[0].attempt_count),
        ("PENDING", 0)
    );
    let tracking = &fixture.tracking().await[0];
    assert_eq!(tracking.canonical_content_id, "community:post-1");
    assert_eq!(tracking.delivery_status, "PENDING");
    assert_eq!(
        fixture.alarm_states().await,
        [AlarmStateRow {
            kind: "COMMUNITY_POST".to_owned(),
            post_id: "community:post-1".to_owned(),
            content_id: "post-1".to_owned(),
            channel_id: super::CHANNEL.to_owned(),
            actual_published_at: Some(published()),
            detected_at: detected,
            alarm_sent_at: None,
            delivery_status: "DETECTED".to_owned(),
        }]
    );
    let sources = fixture.source_posts().await;
    assert_eq!(
        (sources[0].post_id.as_str(), sources[0].detected_at),
        ("community:post-1", detected)
    );
    assert_eq!(
        fixture.watermark(WatermarkType::CommunityPost).await,
        (true, "post-1".to_owned())
    );
}

#[tokio::test]
async fn reobserving_a_post_rewrites_it_only_when_counts_change_or_published_at_appears() {
    let fixture = Fixture::new().await;
    let observe = |published_at: Option<SystemTime>, likes: i64| {
        fixture.community(batch(
            vec![post("post-reobserved", published_at, likes)],
            Vec::new(),
        ))
    };
    observe(None, 10).await.expect("first");
    let first = version(&fixture, "post-reobserved").await;
    observe(None, 10).await.expect("unchanged");
    assert_eq!(version(&fixture, "post-reobserved").await, first);

    observe(Some(published()), 10).await.expect("enriched");
    let enriched = version(&fixture, "post-reobserved").await;
    assert_ne!(enriched.0, first.0);
    assert_eq!(enriched.2, Some(published()));

    observe(Some(published() + Duration::from_secs(300)), 11)
        .await
        .expect("counted");
    let counted = version(&fixture, "post-reobserved").await;
    assert_ne!(counted.0, enriched.0);
    assert_eq!((counted.2, counted.3), (Some(published()), 11));
    assert!(counted.1 > first.1);
}

#[tokio::test]
async fn community_payloads_must_agree_with_the_stored_post() {
    let fixture = Fixture::new().await;
    let stored = post("post-1", Some(published()), 10);
    let mut shifted = community_post(&stored, "post-1");
    let mut renamed = community_post(&stored, "post-1");
    if let Payload::CommunityPost(payload) = &mut shifted.payload {
        payload.published_at = "2026-04-10T10:11:12+09:00"
            .parse::<hololive_shared::rfc3339::Timestamp>()
            .ok();
    }
    if let Payload::CommunityPost(payload) = &mut renamed.payload {
        payload.canonical_post_id = "community:post-other".to_owned();
    }
    let mismatch = fixture
        .community(batch(vec![stored.clone()], vec![shifted]))
        .await
        .expect_err("offset");
    let WriteError::Payload { subject, problem } = mismatch else {
        panic!("payload error expected: {mismatch:?}");
    };
    assert_eq!(subject, Subject::Post("post-1".to_owned()));
    assert!(
        matches!(problem, PayloadProblem::PublishedAtMismatch { .. }),
        "{problem:?}"
    );
    let renamed = fixture
        .community(batch(vec![stored], vec![renamed]))
        .await
        .expect_err("canonical");
    assert!(
        matches!(
            renamed,
            WriteError::Payload {
                problem: PayloadProblem::CanonicalMismatch { .. },
                ..
            }
        ),
        "{renamed:?}"
    );
    assert_eq!(fixture.count(&COUNT_POSTS).await, 0);
    assert_eq!(fixture.outbox().await, []);
}

fn seed(status: &'static str, sent_at: Option<SystemTime>) -> Seed<'static> {
    Seed {
        kind: OutboxKind::CommunityPost,
        content_id: "post-1",
        payload: r#"{"canonical_post_id":"community:post-1","post_id":"post-1"}"#,
        status,
        attempt_count: 1,
        created_at: published() - Duration::from_secs(300),
        sent_at,
        error: None,
    }
}

#[tokio::test]
async fn a_sent_outbox_row_backfills_the_tracking_sent_state() {
    let fixture = Fixture::new().await;
    let detected = published() + Duration::from_secs(20);
    let sent = detected + Duration::from_secs(40);
    fixture.seed_outbox(&seed("SENT", Some(sent))).await;
    fixture
        .community(with_tracking(
            &post("post-1", Some(published()), 10),
            detected,
        ))
        .await
        .expect("persist");
    let tracking = &fixture.tracking().await[0];
    assert_eq!(
        (tracking.alarm_sent_at, tracking.delivery_status.as_str()),
        (Some(sent), "SENT")
    );
    assert_eq!(
        (tracking.latency_millis, tracking.latency_exceeded),
        (Some(60_000), Some(false))
    );
}

#[tokio::test]
async fn a_sent_delivery_backfills_the_tracking_sent_state() {
    let fixture = Fixture::new().await;
    let detected = published() + Duration::from_secs(20);
    let sent = detected + Duration::from_secs(40);
    let outbox_id = fixture.seed_outbox(&seed("PENDING", None)).await;
    fixture.seed_delivery(outbox_id, sent).await;
    fixture
        .community(with_tracking(
            &post("post-1", Some(published()), 10),
            detected,
        ))
        .await
        .expect("persist");
    let tracking = &fixture.tracking().await[0];
    assert_eq!(
        (tracking.alarm_sent_at, tracking.delivery_status.as_str()),
        (Some(sent), "SENT")
    );
    let state = &fixture.alarm_states().await[0];
    assert_eq!(
        (state.alarm_sent_at, state.delivery_status.as_str()),
        (Some(sent), "SENT")
    );
}

#[tokio::test]
async fn a_duplicate_post_poll_keeps_one_post_state_with_the_earliest_detection() {
    let fixture = Fixture::new().await;
    let detected = published() + Duration::from_secs(20);
    let duplicate = post("post-duplicate", Some(published()), 10);
    let seeded = tracked(
        OutboxKind::CommunityPost,
        "post-duplicate",
        Some(published()),
        detected,
    );
    fixture
        .seed_alarm_state(&seeded, "community:post-duplicate")
        .await;
    let later = with_tracking(&duplicate, detected + Duration::from_secs(60));
    fixture.community(later.clone()).await.expect("persist");
    fixture.community(later).await.expect("replay");
    assert_eq!(fixture.outbox().await.len(), 1);
    assert_eq!(
        fixture.tracking().await[0].canonical_content_id,
        "community:post-duplicate"
    );
    let states = fixture.alarm_states().await;
    assert_eq!(states.len(), 1);
    assert_eq!(
        (states[0].post_id.as_str(), states[0].content_id.as_str()),
        ("community:post-duplicate", "post-duplicate")
    );
    assert_eq!(
        (states[0].detected_at, states[0].delivery_status.as_str()),
        (detected, "DETECTED")
    );
}
