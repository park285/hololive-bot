use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_model::contracts::sourceobservation::{
    ChannelListCoverageV1, Completeness, Continuity, Envelope, LeaseProof, ObservationKind,
    Provider, VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION, VideoListItemV1, VideoListV1,
    VideoPublicationStatus, VideoPublicationV1, marshal_payload_v1,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_valkey::testvalkey;
use hololive_valkey::{Channel, Signaler, Valkey};
use hololive_youtube_canonical::model::timestamp;

use super::support::{CHANNEL, Fixture, Spec, envelope};

fn trusted(proof: &LeaseProof, video_id: &str) -> VideoListItemV1 {
    let published =
        Timestamp::new(proof.scheduled_for.get() - Duration::from_hours(1)).expect("published");
    VideoListItemV1 {
        video_id: video_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        title: video_id.to_owned(),
        published_at: Some(published),
        publication: Some(VideoPublicationV1 {
            status: Some(VideoPublicationStatus::Published),
            published_at: Some(published),
            scheduled_for: None,
            checked_at: proof.scheduled_for,
        }),
        ..VideoListItemV1::default()
    }
}

fn video_list(proof: &LeaseProof, video_ids: &[&str]) -> Envelope {
    list_envelope(
        proof,
        video_ids.iter().map(|id| trusted(proof, id)).collect(),
    )
}

fn list_envelope(proof: &LeaseProof, videos: Vec<VideoListItemV1>) -> Envelope {
    let payload = marshal_payload_v1(&VideoListV1 {
        channel_id: CHANNEL.to_owned(),
        videos,
        coverage: ChannelListCoverageV1 {
            channel_id: CHANNEL.to_owned(),
            max_results: 10,
            exhausted: true,
            ..ChannelListCoverageV1::default()
        },
    })
    .expect("video list payload");
    let spec = Spec {
        provider: Provider::YouTubeJs,
        kind: ObservationKind::VideoList,
        subject: CHANNEL,
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
    };
    envelope(
        &spec,
        proof,
        payload,
        VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION,
    )
}

async fn seed_watermark(fixture: &Fixture) {
    fixture
        .execute(
            "INSERT INTO youtube_content_watermarks (channel_id, watermark_type, initialized, last_content_id)
             VALUES ('UC_TEST', 'VIDEO', TRUE, 'old-video')",
            &[],
        )
        .await;
    fixture
        .execute(
            "INSERT INTO youtube_content_channel_heads (channel_id, observation_kind, earliest_complete_effective_at)
             VALUES ('UC_TEST', 'video_list', TIMESTAMPTZ '2026-08-01 00:00:00+00')",
            &[],
        )
        .await;
}

struct Wakeup {
    producer: Valkey,
    consumer: Valkey,
    queue: &'static str,
    guard: &'static str,
}

impl Wakeup {
    async fn new() -> Self {
        let producer = Valkey::connect(&testvalkey::service(testvalkey::Service::Api, 6))
            .await
            .expect("api valkey");
        let consumer = Valkey::connect(&testvalkey::service(testvalkey::Service::Worker, 6))
            .await
            .expect("worker valkey");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let queue: &'static str = format!(
            "youtube:delivery:test-wakeup:{}:{nonce}",
            std::process::id()
        )
        .leak();
        let guard: &'static str = format!("{queue}:guard").leak();
        Self {
            producer,
            consumer,
            queue,
            guard,
        }
    }

    fn signaler(&self) -> Signaler {
        Signaler::new(
            &self.producer,
            Channel {
                name: "test_youtube_delivery",
                queue: self.queue,
                guard: self.guard,
            },
        )
    }

    async fn token(&self) -> Option<String> {
        self.consumer
            .queue()
            .pop_wait(self.queue, Duration::from_millis(200))
            .await
            .expect("pop wakeup")
    }

    async fn reopen_guard(&self) {
        self.consumer
            .delete(&[self.guard.to_owned()])
            .await
            .expect("delete guard");
    }
}

#[tokio::test]
async fn new_video_queues_one_notification_and_signals_only_when_queued() {
    let fixture = Fixture::new().await;
    seed_watermark(&fixture).await;
    let wakeup = Wakeup::new().await;
    let consumer = fixture.consumer().with_wakeup(Arc::new(wakeup.signaler()));
    let proof = fixture
        .seed_lease(
            Provider::YouTubeJs,
            ObservationKind::VideoList,
            CHANNEL,
            "youtubejs_content",
        )
        .await;
    fixture
        .consume(&consumer, &video_list(&proof, &["vid-a"]))
        .await;
    assert_eq!(fixture.count("youtube_notification_outbox").await, 1);
    assert!(wakeup.token().await.is_some());
    wakeup.reopen_guard().await;
    let proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    fixture.consume(&consumer, &video_list(&proof, &[])).await;
    assert_eq!(fixture.count("youtube_notification_outbox").await, 1);
    assert_eq!(wakeup.token().await, None);
    let kind: String = fixture
        .scalar(
            "SELECT kind || ':' || content_id FROM youtube_notification_outbox",
            &[],
        )
        .await;
    assert_eq!(kind, "NEW_VIDEO:vid-a");
}

fn premiere(proof: &LeaseProof, scheduled: SystemTime) -> VideoListItemV1 {
    let scheduled = timestamp(scheduled).expect("scheduled");
    VideoListItemV1 {
        video_id: "vid-a".to_owned(),
        channel_id: CHANNEL.to_owned(),
        title: "Premiere title".to_owned(),
        scheduled_for: Some(scheduled),
        is_premiere: Some(true),
        publication: Some(VideoPublicationV1 {
            status: Some(VideoPublicationStatus::UpcomingPremiere),
            published_at: None,
            scheduled_for: Some(scheduled),
            checked_at: proof.scheduled_for,
        }),
        ..VideoListItemV1::default()
    }
}

fn whole_second_now() -> SystemTime {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    UNIX_EPOCH + Duration::from_secs(seconds)
}

#[tokio::test]
async fn premiere_classification_keeps_candidate_last_seen_without_notification() {
    let fixture = Fixture::new().await;
    seed_watermark(&fixture).await;
    let proof = fixture
        .seed_lease(
            Provider::YouTubeJs,
            ObservationKind::VideoList,
            CHANNEL,
            "youtubejs_content",
        )
        .await;
    let now = whole_second_now();
    let proof = fixture
        .advance_lease_to(
            &proof,
            timestamp(now - Duration::from_secs(1)).expect("slot"),
        )
        .await;
    let (seen, scheduled) = (
        now - Duration::from_secs(60),
        now + Duration::from_secs(300),
    );
    fixture
        .execute(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, scheduled_start_time, last_seen_at, lifecycle_origin)
             VALUES ('vid-a', 'UC_TEST', 'UPCOMING', 'Candidate title', $1, $2, 'metadata_only')",
            &[&scheduled, &seen],
        )
        .await;
    let consumer = fixture.consumer();
    fixture
        .consume(
            &consumer,
            &list_envelope(&proof, vec![premiere(&proof, scheduled)]),
        )
        .await;
    let kept: bool = fixture
        .scalar(
            "SELECT is_premiere AND last_seen_at = $1 FROM youtube_live_sessions WHERE video_id = 'vid-a'",
            &[&seen],
        )
        .await;
    assert!(kept);
    let notices: i64 = fixture
        .scalar(
            "SELECT count(*) FROM youtube_notification_outbox WHERE content_id = 'vid-a'",
            &[],
        )
        .await;
    assert_eq!(notices, 0);
}

async fn seed_legacy_clock(fixture: &Fixture) {
    let coverage = marshal_payload_v1(&ChannelListCoverageV1 {
        channel_id: CHANNEL.to_owned(),
        max_results: 10,
        exhausted: true,
        ..ChannelListCoverageV1::default()
    })
    .expect("coverage");
    fixture
        .execute(
            "INSERT INTO youtube_videos (video_id, channel_id, title, view_count, first_seen_at, last_seen_at)
             VALUES ('vid-old', 'UC_TEST', 'vid-old', 1, TIMESTAMPTZ '2026-08-14 00:00:00+00', TIMESTAMPTZ '2026-08-14 00:00:00+00')",
            &[],
        )
        .await;
    fixture
        .execute(
            "INSERT INTO youtube_content_evidence_clocks (
                 video_id, first_positive_effective_at, last_positive_effective_at, last_positive_received_at,
                 last_positive_value_sha256, last_positive_scope_sha256, last_positive_coverage
             ) VALUES (
                 'vid-old', TIMESTAMPTZ '0001-01-01 00:00:00+00', TIMESTAMPTZ '2026-08-14 00:00:00+00',
                 TIMESTAMPTZ '2026-08-14 00:00:00+00', repeat('ab', 32), repeat('ab', 32), $1::text::jsonb
             )",
            &[&coverage],
        )
        .await;
}

#[tokio::test]
async fn legacy_zero_first_positive_clock_survives_content_rewrite() {
    let fixture = Fixture::new().await;
    seed_watermark(&fixture).await;
    seed_legacy_clock(&fixture).await;
    let consumer = fixture.consumer();
    let proof = fixture
        .seed_lease(
            Provider::YouTubeJs,
            ObservationKind::VideoList,
            CHANNEL,
            "youtubejs_content",
        )
        .await;
    fixture
        .consume(&consumer, &video_list(&proof, &["vid-old"]))
        .await;
    let clocks: String = fixture
        .scalar(
            "SELECT (first_positive_effective_at = TIMESTAMPTZ '0001-01-01 00:00:00+00')::text || ':'
                    || (last_positive_effective_at > TIMESTAMPTZ '2026-08-14 00:00:00+00')::text || ':'
                    || (last_positive_value_sha256 <> repeat('ab', 32))::text
             FROM youtube_content_evidence_clocks WHERE video_id = 'vid-old'",
            &[],
        )
        .await;
    assert_eq!(clocks, "true:true:true");
}
