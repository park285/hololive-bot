use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION;
use hololive_model::contracts::sourceobservation::{
    ChannelListCoverageV1, Completeness, ObservationKind, Provider, VideoListFiltersV1,
    VideoListV1, VideoPublicationStatus, VideoPublicationV1, marshal_payload_v1,
};
use hololive_model::contracts::sourceobservation::{LeaseProof, VideoListItemV1};
use hololive_model::contracts::youtube::OutboxKind;
use hololive_model::youtube::contentid;
use hololive_shared::rfc3339::Timestamp;

use super::contentkit::{
    Content, MINUTE, VIDEO, items, list_envelope, premiere, seed_catalog_with_clock,
    seed_shorts_watermark, shorts, trusted, unresolved, videos,
};
use super::support::{CHANNEL, at, back, shift};

const COMPLETE: Completeness = Completeness::Complete;
const PARTIAL: Completeness = Completeness::Partial;
const NONE: [&str; 0] = [];

#[tokio::test]
async fn positive_then_complete_negative_marks_missing_without_withdrawal() {
    let mut content = Content::new(Duration::ZERO).await;
    let positive = content
        .publish(videos(&content.proof, COMPLETE, &[VIDEO]))
        .await;
    content.advance(MINUTE).await;
    let negative = content.publish(videos(&content.proof, COMPLETE, &[])).await;
    content.consume().await;
    assert_eq!(
        content.fixture.queue_status(positive).await.as_deref(),
        Some("PROCESSED")
    );
    assert_eq!(
        content.fixture.queue_status(negative).await.as_deref(),
        Some("PENDING")
    );
    assert!(!content.missing(VIDEO).await);
    content.consume().await;
    assert_eq!(
        content.fixture.queue_status(negative).await.as_deref(),
        Some("PROCESSED")
    );
    assert_eq!(content.fixture.count("youtube_videos").await, 1);
    assert_eq!(
        content.fixture.count("youtube_notification_outbox").await,
        1
    );
    assert!(content.missing(VIDEO).await);
    assert!(!content.withdrawn(VIDEO).await);
}

async fn align_received_to_slot(content: &Content, observation_id: i64) {
    content
        .fixture
        .execute(
            "UPDATE source_observations SET received_at = scheduled_for + INTERVAL '1 second' WHERE id = $1",
            &[&observation_id],
        )
        .await;
}

#[tokio::test]
async fn complete_negative_then_older_positive_keeps_missing() {
    let content = Content::new(Duration::ZERO).await;
    let base = content.proof.clone();
    let late = content
        .fixture
        .move_lease(
            &base,
            base.fence_epoch + 1,
            shift(base.scheduled_for, MINUTE),
        )
        .await;
    let negative = content.publish(videos(&late, COMPLETE, &[])).await;
    align_received_to_slot(&content, negative).await;
    content.consume().await;
    assert_eq!(
        content.fixture.queue_status(negative).await.as_deref(),
        Some("PROCESSED")
    );
    let early = content
        .fixture
        .move_lease(&base, base.fence_epoch + 2, base.scheduled_for)
        .await;
    let positive = content.publish(videos(&early, COMPLETE, &[VIDEO])).await;
    align_received_to_slot(&content, positive).await;
    content.consume().await;
    assert_eq!(
        content.fixture.queue_status(positive).await.as_deref(),
        Some("PROCESSED")
    );
    assert_eq!(content.fixture.count("youtube_videos").await, 1);
    assert_eq!(
        content.fixture.count("youtube_notification_outbox").await,
        1
    );
    assert!(content.missing(VIDEO).await);
}

#[tokio::test]
async fn invalid_item_dead_letters_without_blocking_later_item() {
    let mut content = Content::new(Duration::ZERO).await;
    let first = content
        .publish(videos(&content.proof, COMPLETE, &["vid-bad"]))
        .await;
    content
        .fixture
        .execute(
            "UPDATE source_observation_payloads
             SET payload = '{\"broken\":true}'::jsonb, payload_sha256 = sha256(convert_to('{\"broken\":true}', 'UTF8'))
             WHERE id = (SELECT payload_id FROM source_observations WHERE id = $1)",
            &[&first],
        )
        .await;
    content.advance(MINUTE).await;
    let second = content
        .publish(videos(&content.proof, COMPLETE, &["vid-good"]))
        .await;
    content.consume().await;
    assert_eq!(
        content.fixture.queue_status(first).await.as_deref(),
        Some("DEAD_LETTER")
    );
    assert_eq!(
        content.fixture.queue_status(second).await.as_deref(),
        Some("PENDING")
    );
    content.consume().await;
    assert_eq!(
        content.fixture.queue_status(second).await.as_deref(),
        Some("PROCESSED")
    );
}

#[tokio::test]
async fn absent_catalog_row_is_not_rewritten() {
    let content = Content::new(Duration::ZERO).await;
    let last_seen = system(at("2026-01-01T12:00:00Z"));
    seed_catalog_with_clock(&content.fixture, "vid-keep", 42, last_seen).await;
    content
        .publish(videos(&content.proof, COMPLETE, &["vid-new"]))
        .await;
    content.consume().await;
    assert_eq!(content.catalog("vid-keep").await, (42, last_seen));
    assert!(content.missing("vid-keep").await);
    assert!(!content.withdrawn("vid-keep").await);
}

#[tokio::test]
async fn failed_short_notification_is_not_rearmed() {
    let mut content = Content::for_kind(Duration::ZERO, ObservationKind::ShortsList).await;
    seed_shorts_watermark(&content.fixture).await;
    content
        .publish(shorts(&content.proof, COMPLETE, &["vid-s"]))
        .await;
    content.consume().await;
    let content_id = contentid::logical_id(OutboxKind::NewShort, "vid-s").expect("short id");
    content
        .fixture
        .execute(
            "UPDATE youtube_notification_outbox SET status = 'FAILED' WHERE kind = 'NEW_SHORT' AND content_id = $1",
            &[&content_id],
        )
        .await;
    content.advance(MINUTE).await;
    content
        .publish(shorts(&content.proof, COMPLETE, &["vid-s"]))
        .await;
    content.consume().await;
    let status: String = content
        .fixture
        .scalar(
            "SELECT status FROM youtube_notification_outbox WHERE kind = 'NEW_SHORT' AND content_id = $1",
            &[&content_id],
        )
        .await;
    assert_eq!(status, "FAILED");
    assert_eq!(
        content.fixture.count("youtube_notification_outbox").await,
        1
    );
}

#[tokio::test]
async fn partial_then_positive_keeps_present() {
    let mut content = Content::new(Duration::ZERO).await;
    content.publish_consume(PARTIAL, &[]).await;
    content.publish_consume(COMPLETE, &[VIDEO]).await;
    content.assert_boundary(false, false).await;
}

#[tokio::test]
async fn late_positive_clears_missing() {
    let mut content = Content::new(Duration::ZERO).await;
    content.publish_consume(COMPLETE, &[VIDEO]).await;
    content.publish_consume(COMPLETE, &[]).await;
    content.publish_consume(COMPLETE, &[VIDEO]).await;
    content.assert_boundary(false, false).await;
}

#[tokio::test]
async fn narrow_scope_negative_does_not_mark_missing() {
    let mut content = Content::new(Duration::ZERO).await;
    content.publish_consume(COMPLETE, &[VIDEO]).await;
    content.advance(MINUTE).await;
    let payload = marshal_payload_v1(&VideoListV1 {
        channel_id: CHANNEL.to_owned(),
        videos: Vec::new(),
        coverage: ChannelListCoverageV1 {
            channel_id: CHANNEL.to_owned(),
            max_results: 10,
            exhausted: true,
            filters: VideoListFiltersV1 {
                published_after: Some(at("2026-08-10T00:00:00Z")),
                ..VideoListFiltersV1::default()
            },
            ..ChannelListCoverageV1::default()
        },
    })
    .expect("narrow payload");
    content
        .publish(list_envelope(
            &content.proof,
            ObservationKind::VideoList,
            CHANNEL,
            VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION,
            COMPLETE,
            payload,
        ))
        .await;
    content.consume().await;
    content.assert_boundary(false, false).await;
}

#[tokio::test]
async fn one_complete_negative_records_missing() {
    let mut content = Content::new(Duration::ZERO).await;
    content.publish_consume(COMPLETE, &[VIDEO]).await;
    content.publish_consume(COMPLETE, &[]).await;
    content.assert_boundary(true, false).await;
}

#[tokio::test]
async fn two_negatives_past_grace_withdraw() {
    let mut content = Content::new(Duration::from_hours(1)).await;
    content.publish_consume(COMPLETE, &[VIDEO]).await;
    content.publish_consume(COMPLETE, &[]).await;
    let last_positive: SystemTime = content
        .fixture
        .scalar(
            "SELECT last_positive_received_at FROM youtube_content_evidence_clocks WHERE video_id = 'vid-a'",
            &[],
        )
        .await;
    content.advance(MINUTE).await;
    let negative = content.publish(videos(&content.proof, COMPLETE, &[])).await;
    let received = last_positive + Duration::from_hours(1) + Duration::from_secs(1);
    content
        .fixture
        .execute(
            "UPDATE source_observations SET received_at = $1 WHERE id = $2",
            &[&received, &negative],
        )
        .await;
    content.consume().await;
    content.assert_boundary(true, true).await;
}

async fn seed_legacy_baseline_rows(content: &Content) {
    content
        .fixture
        .execute(
            "INSERT INTO youtube_videos (video_id, channel_id, title, first_seen_at, last_seen_at)
             VALUES ('legacy-row', 'UC_TEST', 'legacy-row', TIMESTAMPTZ '2026-07-01 00:00:00Z', TIMESTAMPTZ '2026-07-01 00:00:00Z'),
                    ('legacy-clock', 'UC_TEST', 'legacy-clock', TIMESTAMPTZ '2026-07-01 00:00:00Z', TIMESTAMPTZ '2026-07-01 00:00:00Z')",
            &[],
        )
        .await;
    content
        .fixture
        .execute(
            "INSERT INTO youtube_content_evidence_clocks (
                 video_id, first_positive_effective_at, last_positive_effective_at, last_positive_received_at,
                 last_positive_value_sha256, last_positive_scope_sha256, last_positive_coverage
             ) VALUES (
                 'legacy-clock', TIMESTAMPTZ '0001-01-01 00:00:00Z', TIMESTAMPTZ '0001-01-01 00:00:00Z',
                 TIMESTAMPTZ '2026-07-01 00:00:00Z', repeat('ab', 32), repeat('ab', 32),
                 '{\"channel_id\":\"UC_TEST\",\"max_results\":10,\"exhausted\":true,\"filters\":{\"include_upcoming\":false}}'::jsonb
             )",
            &[],
        )
        .await;
}

fn system(at: Timestamp) -> SystemTime {
    hololive_youtube_canonical::model::system_time(at)
}

async fn list_at(
    content: &mut Content,
    base: &LeaseProof,
    epoch: i64,
    at: Timestamp,
    list: Vec<VideoListItemV1>,
) {
    content.proof = content
        .fixture
        .move_lease(base, base.fence_epoch + epoch, at)
        .await;
    content.publish_items(PARTIAL, list).await;
    content.consume().await;
}

#[tokio::test]
async fn novelty_baseline_takes_earliest_accepted_list_without_legacy_backfill() {
    let mut content = Content::bare(Duration::ZERO).await;
    seed_legacy_baseline_rows(&content).await;
    let base = content.proof.clone();
    let early = base.scheduled_for;
    let middle = shift(early, Duration::from_hours(1));
    let late = shift(early, Duration::from_hours(2));
    let half = Duration::from_mins(30);
    let first = vec![
        trusted("legacy-row", back(middle, half), middle),
        trusted("legacy-clock", back(middle, half), middle),
        trusted("middle-upload", back(middle, MINUTE), middle),
    ];
    list_at(&mut content, &base, 1, middle, first).await;
    assert_eq!(
        content.video_list_head().await,
        (Some(system(middle)), None)
    );
    assert_eq!(content.new_video_outboxes().await, NONE);
    let second = vec![trusted("early-upload", back(early, MINUTE), early)];
    list_at(&mut content, &base, 2, early, second).await;
    assert_eq!(content.video_list_head().await, (Some(system(early)), None));
    assert_eq!(content.new_video_outboxes().await, NONE);
    let third = vec![
        trusted("late-upload", back(late, MINUTE), late),
        unresolved("early-upload"),
    ];
    list_at(&mut content, &base, 3, late, third).await;
    assert_eq!(content.video_list_head().await, (Some(system(early)), None));
    assert_eq!(content.new_video_outboxes().await, ["late-upload"]);
}

#[tokio::test]
async fn pending_novelty_candidate_notifies_once_when_trusted_evidence_arrives() {
    let mut content = Content::new(Duration::ZERO).await;
    let old = at("2026-07-01T00:00:00Z");
    content
        .publish_items(
            COMPLETE,
            vec![
                unresolved("late"),
                trusted("old", old, content.proof.scheduled_for),
            ],
        )
        .await;
    content.consume().await;
    assert_eq!(content.fixture.count("youtube_videos").await, 2);
    assert_eq!(
        content
            .fixture
            .count("youtube_content_evidence_clocks")
            .await,
        2
    );
    assert_eq!(content.new_video_outboxes().await, NONE);
    assert!(content.novelty_pending("late").await);
    assert!(!content.novelty_pending("old").await);
    content.advance(MINUTE).await;
    let mut player = unresolved("late");
    player.publication = Some(VideoPublicationV1 {
        status: Some(VideoPublicationStatus::Unresolved),
        published_at: None,
        scheduled_for: None,
        checked_at: content.proof.scheduled_for,
    });
    content
        .publish_items(COMPLETE, vec![player, unresolved("old")])
        .await;
    content.consume().await;
    assert_eq!(content.new_video_outboxes().await, NONE);
    assert!(content.novelty_pending("late").await);
    for age in [Duration::from_secs(30), Duration::from_secs(90)] {
        content.advance(MINUTE).await;
        let slot = content.proof.scheduled_for;
        content
            .publish_items(
                COMPLETE,
                vec![trusted("late", back(slot, age), slot), unresolved("old")],
            )
            .await;
        content.consume().await;
        assert_eq!(content.new_video_outboxes().await, ["late"]);
        assert!(!content.novelty_pending("late").await);
    }
}

#[tokio::test]
async fn videos_known_elsewhere_stay_silent() {
    let content = Content::new(Duration::ZERO).await;
    content
        .fixture
        .execute(
            "INSERT INTO youtube_videos (video_id, channel_id, title, is_short, first_seen_at, last_seen_at)
             VALUES ('other-channel', 'UC_OTHER', 'other-channel', FALSE, NOW(), NOW()),
                    ('known-short', 'UC_TEST', 'known-short', TRUE, NOW(), NOW())",
            &[],
        )
        .await;
    let slot = content.proof.scheduled_for;
    let published = back(slot, Duration::from_hours(1));
    content
        .publish_items(
            COMPLETE,
            vec![
                trusted("other-channel", published, slot),
                trusted("known-short", published, slot),
                trusted("fresh", published, slot),
            ],
        )
        .await;
    content.consume().await;
    assert_eq!(content.new_video_outboxes().await, ["fresh"]);
}

#[tokio::test]
async fn premiere_stays_silent_from_discovery_through_release() {
    let mut content = Content::new(Duration::ZERO).await;
    let scheduled = shift(content.proof.scheduled_for, Duration::from_hours(2));
    content
        .publish_items(
            COMPLETE,
            vec![premiere(VIDEO, scheduled, content.proof.scheduled_for)],
        )
        .await;
    content.consume().await;
    assert_eq!(content.new_video_outboxes().await, NONE);
    assert_eq!(
        content.live_premiere().await,
        ("UPCOMING".to_owned(), Some(true))
    );
    content.advance(Duration::from_hours(3)).await;
    content
        .publish_items(
            COMPLETE,
            vec![trusted(VIDEO, scheduled, content.proof.scheduled_for)],
        )
        .await;
    content.consume().await;
    assert_eq!(content.new_video_outboxes().await, NONE);
}

#[tokio::test]
async fn baseline_premiere_stays_silent_through_release() {
    let mut content = Content::bare(Duration::ZERO).await;
    let slot = content.proof.scheduled_for;
    let scheduled = shift(slot, Duration::from_hours(2));
    content
        .publish_items(
            PARTIAL,
            vec![
                premiere(VIDEO, scheduled, slot),
                trusted("baseline-upload", back(slot, MINUTE), slot),
            ],
        )
        .await;
    content.consume().await;
    assert_eq!(content.new_video_outboxes().await, NONE);
    assert_eq!(
        content.live_premiere().await,
        ("UPCOMING".to_owned(), Some(true))
    );
    content.advance(Duration::from_hours(3)).await;
    let slot = content.proof.scheduled_for;
    content
        .publish_items(
            PARTIAL,
            vec![
                trusted(VIDEO, scheduled, slot),
                unresolved("baseline-upload"),
            ],
        )
        .await;
    content.consume().await;
    assert_eq!(content.new_video_outboxes().await, NONE);
}

#[tokio::test]
async fn video_list_claims_keep_same_channel_order() {
    let mut content = Content::bare(Duration::ZERO).await;
    let fixture = &content.fixture;
    fixture
        .execute(
            "INSERT INTO youtube_collection_targets (
                 projection_generation, subject_key, observation_kind, priority, poll_interval_ms, enabled, member_since_generation
             ) VALUES ($1, 'UC_TEST', 'shorts_list', 50, 60000, TRUE, $1)",
            &[&content.proof.projection_generation],
        )
        .await;
    fixture
        .execute(
            "UPDATE youtube_collection_job_leases SET membership_target_count = 2 WHERE job_key = $1",
            &[&content.proof.job_key],
        )
        .await;
    let first = content
        .publish_items(PARTIAL, vec![unresolved("known")])
        .await;
    content.advance(MINUTE).await;
    let slot = content.proof.scheduled_for;
    let published = content
        .fixture
        .publish_all(vec![
            items(
                &content.proof,
                PARTIAL,
                vec![
                    unresolved("known"),
                    trusted("new", back(slot, MINUTE), slot),
                ],
            ),
            shorts(&content.proof, PARTIAL, &["short"]),
        ])
        .await;
    let (second, short) = (
        published.results[0].observation_id,
        published.results[1].observation_id,
    );
    set_available(&content, first, DEFER).await;
    assert_eq!(content.claimed().await, [short]);
    other_channel_claims_first(&content).await;
    set_available(&content, first, RELEASE).await;
    assert_eq!(content.consume_one().await, first);
    assert_eq!(content.claimed().await, [second]);
}

#[tokio::test]
async fn a_deferred_list_head_blocks_ties_and_later_slots_even_with_lower_ids() {
    let mut content = Content::for_kind(Duration::ZERO, ObservationKind::ShortsList).await;
    let later = content.publish_window(&["later"]).await;
    content.advance(MINUTE).await;
    let head = content.publish_window(&["head"]).await;
    content.advance(MINUTE).await;
    let tied = content.publish_window(&["tied"]).await;
    assert!(later < head && head < tied);
    content
        .fixture
        .execute(
            "UPDATE source_observations
             SET scheduled_for = CASE WHEN id = $1 THEN NOW() ELSE NOW() - INTERVAL '1 hour' END
             WHERE id IN ($1, $2, $3)",
            &[&later, &head, &tied],
        )
        .await;
    set_available(&content, head, DEFER).await;
    assert_eq!(content.ready_depth().await, 0);
    assert_eq!(content.claimed().await, Vec::<i64>::new());
    set_available(&content, head, RELEASE).await;
    assert_eq!(content.ready_depth().await, 1);
    assert_eq!(content.claimed().await, [head]);
}

const DEFER: &str = "UPDATE source_observation_queue SET available_at = NOW() + INTERVAL '1 hour' WHERE observation_id = $1";
const RELEASE: &str = "UPDATE source_observation_queue SET available_at = NOW() - INTERVAL '1 second' WHERE observation_id = $1";

async fn set_available(content: &Content, observation_id: i64, sql: &'static str) {
    content.fixture.execute(sql, &[&observation_id]).await;
}

async fn other_channel_claims_first(content: &Content) {
    content
        .fixture
        .execute("UPDATE youtube_collection_projection_generations SET status = 'RETIRED' WHERE status = 'CURRENT'", &[])
        .await;
    let other = content
        .fixture
        .seed_lease(
            Provider::YouTubeJs,
            ObservationKind::VideoList,
            "UC_OTHER",
            "youtubejs_content",
        )
        .await;
    let item = VideoListItemV1 {
        channel_id: "UC_OTHER".to_owned(),
        ..unresolved("other")
    };
    let id = content
        .fixture
        .publish(&super::contentkit::channel_videos(
            &other,
            "UC_OTHER",
            PARTIAL,
            vec![item],
        ))
        .await;
    assert_eq!(content.claimed().await, [id]);
}
