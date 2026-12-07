use std::time::{Duration, SystemTime};

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres::Statement;

use super::{
    COUNT_VIDEOS, Fixture, Seed, SourcePostRow, TrackingRow, at, new_short, new_video, tracked,
    video, watermark,
};
use crate::youtube::canonicalwrite::{PayloadProblem, Subject, VideoBatch, WriteError};
use crate::youtube::model::{Notification, Payload, Video, WatermarkType};

const WATERMARK_VERSION: Statement =
    Statement::asset("SELECT xmin::text FROM youtube_content_watermarks");
const VIDEO_VERSION: Statement = Statement::asset(
    "SELECT xmin::text, published_at, view_count FROM youtube_videos WHERE video_id = $1",
);

fn batch(videos: Vec<Video>, notifications: Vec<Notification>) -> VideoBatch {
    VideoBatch {
        videos,
        notifications,
        ..VideoBatch::default()
    }
}

async fn version(fixture: &Fixture, video_id: &str) -> (String, Option<SystemTime>, i64) {
    let rows = fixture.rows(&VIDEO_VERSION, &[&video_id]).await;
    (rows[0].get(0), rows[0].get(1), rows[0].get(2))
}

#[tokio::test]
async fn batches_larger_than_one_chunk_persist_every_row_and_reobservation_adds_no_outbox_row() {
    let fixture = Fixture::new().await;
    let videos: Vec<Video> = (0..55)
        .map(|i| video(&format!("video-{i:03}"), i % 2 == 0, None))
        .collect();
    let notifications = videos.iter().map(new_video).collect();
    let first = VideoBatch {
        watermark: Some(watermark(WatermarkType::Video, "video-054")),
        ..batch(videos, notifications)
    };
    fixture.videos(first).await.expect("persist");
    assert_eq!(fixture.count(&COUNT_VIDEOS).await, 55);
    assert_eq!(fixture.outbox().await.len(), 55);
    assert_eq!(
        fixture.watermark(WatermarkType::Video).await,
        (true, "video-054".to_owned())
    );

    let again = Video {
        view_count: 999,
        ..video("video-000", false, None)
    };
    let second = VideoBatch {
        watermark: Some(watermark(WatermarkType::Video, "video-000")),
        ..batch(vec![again.clone()], vec![new_video(&again)])
    };
    fixture.videos(second).await.expect("persist again");
    assert_eq!(version(&fixture, "video-000").await.2, 999);
    assert_eq!(fixture.outbox().await.len(), 55);
    assert_eq!(
        fixture.watermark(WatermarkType::Video).await,
        (true, "video-000".to_owned())
    );
}

#[tokio::test]
async fn an_identical_watermark_keeps_its_row_version() {
    let fixture = Fixture::new().await;
    let persisted = || VideoBatch {
        watermark: Some(watermark(WatermarkType::Video, "video-1")),
        ..VideoBatch::default()
    };
    fixture.videos(persisted()).await.expect("first");
    let first: String = fixture.scalar(&WATERMARK_VERSION, &[]).await;
    fixture.videos(persisted()).await.expect("identical");
    assert_eq!(
        fixture.scalar::<String>(&WATERMARK_VERSION, &[]).await,
        first
    );
    let moved = VideoBatch {
        watermark: Some(watermark(WatermarkType::Video, "video-2")),
        ..VideoBatch::default()
    };
    fixture.videos(moved).await.expect("moved");
    assert_ne!(
        fixture.scalar::<String>(&WATERMARK_VERSION, &[]).await,
        first
    );
}

#[tokio::test]
async fn unchanged_videos_keep_their_row_version_and_published_at_is_set_once() {
    let fixture = Fixture::new().await;
    let mut stable = video("video-stable", false, None);
    fixture
        .videos(batch(vec![stable.clone()], Vec::new()))
        .await
        .expect("insert");
    let inserted = version(&fixture, "video-stable").await;
    fixture
        .videos(batch(vec![stable.clone()], Vec::new()))
        .await
        .expect("unchanged");
    assert_eq!(version(&fixture, "video-stable").await, inserted);

    stable.view_count = 11;
    fixture
        .videos(batch(vec![stable.clone()], Vec::new()))
        .await
        .expect("viewed");
    let viewed = version(&fixture, "video-stable").await;
    assert_ne!(viewed.0, inserted.0);

    let first = at("2026-04-10T01:11:12Z");
    stable.published_at = Some(first);
    fixture
        .videos(batch(vec![stable.clone()], Vec::new()))
        .await
        .expect("published");
    let published = version(&fixture, "video-stable").await;
    assert_ne!(published.0, viewed.0);
    assert_eq!(published.1, Some(first));

    stable.published_at = Some(first + Duration::from_secs(300));
    stable.view_count = 12;
    fixture
        .videos(batch(vec![stable], Vec::new()))
        .await
        .expect("later");
    assert_eq!(version(&fixture, "video-stable").await.1, Some(first));
}

#[tokio::test]
async fn one_outbox_row_exists_per_kind_and_content_id() {
    let fixture = Fixture::new().await;
    let plain = video("video-1", false, None);
    let mut retitled = new_video(&plain);
    if let Payload::NewVideo(payload) = &mut retitled.payload {
        payload.fields.title = "duplicate".to_owned();
    }
    let notifications = vec![new_video(&plain), new_short(&plain, "video-1"), retitled];
    fixture
        .videos(batch(vec![plain.clone()], notifications))
        .await
        .expect("persist");
    fixture
        .videos(batch(vec![plain.clone()], vec![new_video(&plain)]))
        .await
        .expect("replay");
    let outbox = fixture.outbox().await;
    let keys: Vec<(&str, &str)> = outbox
        .iter()
        .map(|row| (row.kind.as_str(), row.content_id.as_str()))
        .collect();
    assert_eq!(
        keys,
        [("NEW_VIDEO", "video-1"), ("NEW_SHORT", "short:video-1")]
    );
    assert!(
        outbox[0].payload.contains(r#""title": "title-video-1""#),
        "{}",
        outbox[0].payload
    );
}

#[tokio::test]
async fn concurrent_writers_leave_one_outbox_row() {
    let fixture = Fixture::new().await;
    let race = video("video-race", false, None);
    let write = || fixture.videos(batch(vec![race.clone()], vec![new_video(&race)]));
    let (left, right) = tokio::join!(write(), write());
    left.expect("left writer");
    right.expect("right writer");
    assert_eq!(fixture.outbox().await.len(), 1);
}

#[tokio::test]
async fn an_existing_outbox_lifecycle_row_is_never_rewritten() {
    let fixture = Fixture::new().await;
    let created_at = at("2026-04-10T01:00:00Z");
    let seed = Seed {
        kind: OutboxKind::NewVideo,
        content_id: "video-1",
        payload: r#"{"video_id":"video-1","version":"old"}"#,
        status: "FAILED",
        attempt_count: 3,
        created_at,
        sent_at: None,
        error: Some("video failed"),
    };
    let id = fixture.seed_outbox(&seed).await;
    let fresh = Video {
        view_count: 999,
        ..video("video-1", false, None)
    };
    fixture
        .videos(batch(vec![fresh.clone()], vec![new_video(&fresh)]))
        .await
        .expect("persist");
    let outbox = fixture.outbox().await;
    assert_eq!(outbox.len(), 1);
    let row = &outbox[0];
    assert_eq!(
        (row.id, row.status.as_str(), row.attempt_count),
        (id, "FAILED", 3)
    );
    assert_eq!(
        (row.next_attempt_at, row.error.as_str()),
        (created_at, "video failed")
    );
    assert!(
        row.payload.contains(r#""version": "old""#),
        "{}",
        row.payload
    );
}

#[tokio::test]
async fn a_blank_notification_content_id_rejects_the_whole_batch() {
    let fixture = Fixture::new().await;
    let plain = video("video-1", false, None);
    let mut blank = new_short(&plain, "   ");
    blank.content_id = "   ".to_owned();
    let error = fixture
        .videos(batch(vec![plain], vec![blank]))
        .await
        .expect_err("blank id");
    assert!(
        matches!(error, WriteError::Notification { index: 0 }),
        "{error:?}"
    );
    assert_eq!(fixture.count(&COUNT_VIDEOS).await, 0);
    assert_eq!(fixture.outbox().await, []);
}

fn pending_short(published: SystemTime, detected: SystemTime) -> TrackingRow {
    TrackingRow {
        kind: "NEW_SHORT".to_owned(),
        content_id: "short:short-1".to_owned(),
        canonical_content_id: "short:short-1".to_owned(),
        channel_id: super::CHANNEL.to_owned(),
        actual_published_at: Some(published),
        detected_at: detected,
        alarm_sent_at: None,
        latency_millis: None,
        latency_exceeded: None,
        delivery_status: "PENDING".to_owned(),
    }
}

#[tokio::test]
async fn shorts_are_stored_under_their_canonical_content_id() {
    let fixture = Fixture::new().await;
    let published = at("2026-04-10T10:11:12.123+09:00");
    let short = Video {
        view_count: 42,
        ..video("short-1", true, Some(published))
    };
    let detected = at("2026-04-10T01:11:32Z");
    let first = VideoBatch {
        tracking: vec![tracked(
            OutboxKind::NewShort,
            "short-1",
            Some(published),
            detected,
        )],
        watermark: Some(watermark(WatermarkType::Short, "short:short-1")),
        ..batch(vec![short.clone()], vec![new_short(&short, "short-1")])
    };
    fixture.videos(first).await.expect("persist");
    assert_eq!(version(&fixture, "short-1").await.1, Some(published));
    let outbox = fixture.outbox().await;
    assert_eq!(
        (outbox[0].kind.as_str(), outbox[0].content_id.as_str()),
        ("NEW_SHORT", "short:short-1")
    );
    assert!(
        outbox[0]
            .payload
            .contains(r#""canonical_post_id": "short:short-1""#)
    );
    assert!(
        outbox[0]
            .payload
            .contains(r#""published_at": "2026-04-10T01:11:12.123Z""#)
    );
    assert_eq!(
        fixture.tracking().await,
        [pending_short(published, detected)]
    );
    assert_eq!(fixture.alarm_states().await[0].delivery_status, "DETECTED");
    assert_eq!(
        fixture.watermark(WatermarkType::Short).await,
        (true, "short:short-1".to_owned())
    );
}

#[tokio::test]
async fn short_videos_without_tracking_still_record_their_source_post() {
    let fixture = Fixture::new().await;
    let published = at("2026-04-10T01:11:12Z");
    let short = video("short-1", true, Some(published));
    fixture
        .videos(batch(vec![short], Vec::new()))
        .await
        .expect("persist");
    let rows = fixture.source_posts().await;
    assert_eq!(rows.len(), 1);
    let SourcePostRow {
        kind,
        post_id,
        channel_id,
        actual_published_at,
        ..
    } = &rows[0];
    assert_eq!(
        (kind.as_str(), post_id.as_str(), channel_id.as_str()),
        ("NEW_SHORT", "short:short-1", super::CHANNEL)
    );
    assert_eq!(*actual_published_at, Some(published));
}

#[tokio::test]
async fn known_shorts_without_an_outbox_row_are_not_notified_again() {
    let fixture = Fixture::new().await;
    let known = video("known-short", true, None);
    let fresh = video("new-short", true, None);
    fixture
        .videos(batch(vec![known.clone()], Vec::new()))
        .await
        .expect("seed");
    let detected = at("2026-07-10T13:27:30Z");
    let second = VideoBatch {
        tracking: vec![
            tracked(OutboxKind::NewShort, "short:known-short", None, detected),
            tracked(OutboxKind::NewShort, "short:new-short", None, detected),
        ],
        ..batch(
            vec![known.clone(), fresh.clone()],
            vec![
                new_short(&known, "short:known-short"),
                new_short(&fresh, "short:new-short"),
            ],
        )
    };
    fixture.videos(second).await.expect("persist");
    let outbox: Vec<String> = fixture
        .outbox()
        .await
        .into_iter()
        .map(|row| row.content_id)
        .collect();
    assert_eq!(outbox, ["short:new-short"]);
    let tracking: Vec<String> = fixture
        .tracking()
        .await
        .into_iter()
        .map(|row| row.content_id)
        .collect();
    assert_eq!(tracking, ["short:new-short"]);
}

#[tokio::test]
async fn a_sent_outbox_row_backfills_tracking_and_alarm_state() {
    let fixture = Fixture::new().await;
    let published = at("2026-04-10T01:11:12Z");
    let detected = published + Duration::from_secs(20);
    let sent = detected + Duration::from_secs(150);
    let short = video("video-1", true, Some(published));
    let notification = new_short(&short, "short:video-1");
    let seed = Seed {
        kind: OutboxKind::NewShort,
        content_id: "short:video-1",
        payload: "{}",
        status: "SENT",
        attempt_count: 1,
        created_at: published,
        sent_at: Some(sent),
        error: None,
    };
    fixture.seed_outbox(&seed).await;
    let persisted = VideoBatch {
        tracking: vec![tracked(
            OutboxKind::NewShort,
            "short:video-1",
            Some(published),
            detected,
        )],
        ..batch(vec![short], vec![notification])
    };
    fixture.videos(persisted).await.expect("persist");
    let tracking = &fixture.tracking().await[0];
    assert_eq!(
        (tracking.alarm_sent_at, tracking.delivery_status.as_str()),
        (Some(sent), "SENT")
    );
    assert_eq!(
        (tracking.latency_millis, tracking.latency_exceeded),
        (Some(170_000), Some(true))
    );
    let state = &fixture.alarm_states().await[0];
    assert_eq!(
        (state.alarm_sent_at, state.delivery_status.as_str()),
        (Some(sent), "SENT")
    );
}

#[tokio::test]
async fn short_payloads_must_agree_with_the_stored_video() {
    let fixture = Fixture::new().await;
    let published = at("2026-04-10T01:11:12Z");
    let short = video("short-1", true, Some(published));
    let mut shifted = new_short(&short, "short-1");
    let mut renamed = new_short(&short, "short-1");
    if let Payload::NewShort(payload) = &mut shifted.payload {
        payload.fields.published_at = "2026-04-10T10:11:12+09:00"
            .parse::<hololive_shared::rfc3339::Timestamp>()
            .ok();
    }
    if let Payload::NewShort(payload) = &mut renamed.payload {
        payload.canonical_post_id = "short:short-other".to_owned();
    }
    let mismatch = fixture
        .videos(batch(vec![short.clone()], vec![shifted]))
        .await
        .expect_err("offset");
    let WriteError::Payload { subject, problem } = mismatch else {
        panic!("payload error expected: {mismatch:?}");
    };
    assert_eq!(subject, Subject::Video("short-1".to_owned()));
    assert!(
        matches!(problem, PayloadProblem::PublishedAtMismatch { .. }),
        "{problem:?}"
    );
    let renamed = fixture
        .videos(batch(vec![short], vec![renamed]))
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
    assert_eq!(fixture.count(&COUNT_VIDEOS).await, 0);
}

#[tokio::test]
async fn a_duplicate_short_poll_keeps_one_post_state_with_the_earliest_detection() {
    let fixture = Fixture::new().await;
    let published = at("2026-04-10T01:11:12Z");
    let detected = published + Duration::from_secs(20);
    let short = video("video-duplicate", true, Some(published));
    let seeded = tracked(
        OutboxKind::NewShort,
        "short:video-duplicate",
        Some(published),
        detected,
    );
    fixture
        .seed_alarm_state(&seeded, "short:video-duplicate")
        .await;
    let later = tracked(
        OutboxKind::NewShort,
        "short:video-duplicate",
        Some(published),
        detected + Duration::from_secs(60),
    );
    let persisted = VideoBatch {
        tracking: vec![later],
        ..batch(
            vec![short.clone()],
            vec![new_short(&short, "short:video-duplicate")],
        )
    };
    fixture.videos(persisted).await.expect("persist");
    let states = fixture.alarm_states().await;
    assert_eq!(states.len(), 1);
    assert_eq!(
        (states[0].post_id.as_str(), states[0].content_id.as_str()),
        ("short:video-duplicate", "short:video-duplicate")
    );
    assert_eq!(
        (states[0].detected_at, states[0].alarm_sent_at),
        (detected, None)
    );
    assert_eq!(states[0].delivery_status, "DETECTED");
}
