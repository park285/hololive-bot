use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::{
    ChannelListCoverageV1, Completeness, Continuity, Envelope, LeaseProof, ObservationKind,
    Provider, ShortsListCoverageV1, ShortsListV1, VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION,
    VideoListItemV1, VideoListV1, VideoPublicationStatus, VideoPublicationV1, marshal_payload_v1,
};
use hololive_shared::postgres::{Querier, Statement};
use hololive_shared::rfc3339::Timestamp;

use super::super::{Consumer, Error, Graces, Repository};
use super::support::{CHANNEL, Fixture, Spec, at, back, envelope};

pub const VIDEO: &str = "vid-a";
pub const MINUTE: Duration = Duration::from_secs(60);
pub const CONTENT_KINDS: [ObservationKind; 2] =
    [ObservationKind::VideoList, ObservationKind::ShortsList];

pub fn trusted(video_id: &str, published: Timestamp, checked: Timestamp) -> VideoListItemV1 {
    VideoListItemV1 {
        video_id: video_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        title: video_id.to_owned(),
        published_at: Some(published),
        publication: Some(VideoPublicationV1 {
            status: Some(VideoPublicationStatus::Published),
            published_at: Some(published),
            scheduled_for: None,
            checked_at: checked,
        }),
        ..VideoListItemV1::default()
    }
}

pub fn premiere(video_id: &str, scheduled: Timestamp, checked: Timestamp) -> VideoListItemV1 {
    VideoListItemV1 {
        video_id: video_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        title: video_id.to_owned(),
        scheduled_for: Some(scheduled),
        is_premiere: Some(true),
        publication: Some(VideoPublicationV1 {
            status: Some(VideoPublicationStatus::UpcomingPremiere),
            published_at: None,
            scheduled_for: Some(scheduled),
            checked_at: checked,
        }),
        ..VideoListItemV1::default()
    }
}

pub fn unresolved(video_id: &str) -> VideoListItemV1 {
    VideoListItemV1 {
        video_id: video_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        title: video_id.to_owned(),
        ..VideoListItemV1::default()
    }
}

pub fn list_envelope(
    proof: &LeaseProof,
    (kind, channel, generation): (ObservationKind, &str, i64),
    completeness: Completeness,
    payload: String,
) -> Envelope {
    let spec = Spec {
        provider: Provider::YouTubeJs,
        kind,
        subject: channel,
        completeness,
        continuity: Continuity::Contiguous,
    };
    envelope(&spec, proof, payload, generation)
}

pub fn channel_videos(
    proof: &LeaseProof,
    channel: &str,
    completeness: Completeness,
    videos: Vec<VideoListItemV1>,
) -> Envelope {
    let payload = marshal_payload_v1(&VideoListV1 {
        channel_id: channel.to_owned(),
        videos,
        coverage: ChannelListCoverageV1 {
            channel_id: channel.to_owned(),
            max_results: 10,
            exhausted: completeness == Completeness::Complete,
            ..ChannelListCoverageV1::default()
        },
    })
    .expect("video list payload");
    let identity = (
        ObservationKind::VideoList,
        channel,
        VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION,
    );
    list_envelope(proof, identity, completeness, payload)
}

pub fn items(
    proof: &LeaseProof,
    completeness: Completeness,
    videos: Vec<VideoListItemV1>,
) -> Envelope {
    channel_videos(proof, CHANNEL, completeness, videos)
}

pub fn videos(proof: &LeaseProof, completeness: Completeness, ids: &[&str]) -> Envelope {
    let published = back(proof.scheduled_for, Duration::from_hours(1));
    let list = ids
        .iter()
        .map(|id| trusted(id, published, proof.scheduled_for))
        .collect();
    items(proof, completeness, list)
}

pub fn shorts(proof: &LeaseProof, completeness: Completeness, ids: &[&str]) -> Envelope {
    let payload = shorts_payload(CHANNEL, completeness, ids);
    list_envelope(
        proof,
        (ObservationKind::ShortsList, CHANNEL, 1),
        completeness,
        payload,
    )
}

pub fn short_window(proof: &LeaseProof, channel: &str, ids: &[&str]) -> Envelope {
    let spec = Spec {
        provider: Provider::YouTubeJs,
        kind: ObservationKind::ShortsList,
        subject: channel,
        completeness: Completeness::Partial,
        continuity: Continuity::GapUnresolved,
    };
    envelope(
        &spec,
        proof,
        shorts_payload(channel, Completeness::Partial, ids),
        1,
    )
}

pub fn shorts_payload(channel: &str, completeness: Completeness, ids: &[&str]) -> String {
    let published = at("2026-07-01T00:00:00Z");
    marshal_payload_v1(&ShortsListV1 {
        channel_id: channel.to_owned(),
        videos: ids
            .iter()
            .map(|id| VideoListItemV1 {
                published_at: Some(published),
                channel_id: channel.to_owned(),
                ..unresolved(id)
            })
            .collect(),
        coverage: ShortsListCoverageV1 {
            channel_id: channel.to_owned(),
            max_results: 10,
            exhausted: completeness == Completeness::Complete,
            ..ShortsListCoverageV1::default()
        },
    })
    .expect("shorts payload")
}

pub async fn seed_watermark(fixture: &Fixture, (kind, watermark, last): (&str, &str, &str)) {
    fixture
        .execute(
            "INSERT INTO youtube_content_watermarks (channel_id, watermark_type, initialized, last_content_id)
             VALUES ('UC_TEST', $1, TRUE, $2)",
            &[&watermark, &last],
        )
        .await;
    fixture
        .execute(
            "INSERT INTO youtube_content_channel_heads (channel_id, observation_kind, earliest_complete_effective_at)
             VALUES ('UC_TEST', $1, TIMESTAMPTZ '2026-08-01 00:00:00+00')",
            &[&kind],
        )
        .await;
}

pub async fn seed_video_watermark(fixture: &Fixture) {
    seed_watermark(fixture, ("video_list", "VIDEO", "old-video")).await;
}

pub async fn seed_shorts_watermark(fixture: &Fixture) {
    seed_watermark(fixture, ("shorts_list", "SHORT", "old-short")).await;
}

pub async fn seed_catalog_with_clock(
    fixture: &Fixture,
    video_id: &str,
    views: i64,
    last_seen: SystemTime,
) {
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
             VALUES ($1, 'UC_TEST', $1, $2, $3, $3)",
            &[&video_id, &views, &last_seen],
        )
        .await;
    fixture
        .execute(
            "INSERT INTO youtube_content_evidence_clocks (
                 video_id, first_positive_effective_at, last_positive_effective_at, last_positive_received_at,
                 last_positive_value_sha256, last_positive_scope_sha256, last_positive_coverage
             ) VALUES (
                 $1, TIMESTAMPTZ '2026-08-14 00:00:00+00', TIMESTAMPTZ '2026-08-14 00:00:00+00',
                 TIMESTAMPTZ '2026-08-14 00:00:00+00', repeat('ab', 32), repeat('ab', 32), $2::text::jsonb
             )",
            &[&video_id, &coverage],
        )
        .await;
}

pub struct Content {
    pub fixture: Fixture,
    pub consumer: Consumer,
    pub proof: LeaseProof,
}

impl Content {
    pub async fn bare(grace: Duration) -> Self {
        Self::for_kind(grace, ObservationKind::VideoList).await
    }

    pub async fn for_kind(grace: Duration, kind: ObservationKind) -> Self {
        let fixture = Fixture::new().await;
        let consumer = Consumer::new(
            Repository::new(fixture.runtime.clone()),
            Graces {
                content: grace,
                ..Graces::default()
            },
        );
        let proof = fixture
            .seed_lease((Provider::YouTubeJs, kind), CHANNEL, "youtubejs_content")
            .await;
        Self {
            fixture,
            consumer,
            proof,
        }
    }

    pub async fn new(grace: Duration) -> Self {
        let content = Self::bare(grace).await;
        seed_video_watermark(&content.fixture).await;
        content
    }

    pub async fn publish(&self, envelope: Envelope) -> i64 {
        self.fixture.publish(&envelope).await
    }

    pub async fn publish_items(
        &self,
        completeness: Completeness,
        list: Vec<VideoListItemV1>,
    ) -> i64 {
        self.publish(items(&self.proof, completeness, list)).await
    }

    pub async fn consume(&self) {
        let errors = self.try_consume().await;
        assert!(errors.is_empty(), "{errors:?}");
    }

    pub async fn try_consume(&self) -> Vec<Error> {
        self.fixture
            .consume_kinds(&self.consumer, &CONTENT_KINDS)
            .await
    }

    pub async fn advance(&mut self, delta: Duration) {
        self.proof = self.fixture.advance_lease(&self.proof, delta).await;
    }

    pub async fn publish_consume(&mut self, completeness: Completeness, ids: &[&str]) {
        self.publish(videos(&self.proof, completeness, ids)).await;
        self.consume().await;
        self.advance(MINUTE).await;
    }

    pub async fn optional_time(&self, sql: &'static str, video_id: &str) -> Option<SystemTime> {
        self.fixture.scalar(sql, &[&video_id]).await
    }

    pub async fn missing(&self, video_id: &str) -> bool {
        self.optional_time(
            "SELECT missing_since_effective_at FROM youtube_content_evidence_clocks WHERE video_id = $1",
            video_id,
        )
        .await
        .is_some()
    }

    pub async fn withdrawn(&self, video_id: &str) -> bool {
        self.optional_time(
            "SELECT withdrawn_at FROM youtube_content_evidence_clocks WHERE video_id = $1",
            video_id,
        )
        .await
        .is_some()
    }

    pub async fn novelty_pending(&self, video_id: &str) -> bool {
        self.fixture
            .scalar(
                "SELECT novelty_pending FROM youtube_content_evidence_clocks WHERE video_id = $1",
                &[&video_id],
            )
            .await
    }

    pub async fn new_video_outboxes(&self) -> Vec<String> {
        self.fixture
            .strings(
                "SELECT content_id FROM youtube_notification_outbox WHERE kind = 'NEW_VIDEO' ORDER BY content_id",
                &[],
            )
            .await
    }

    pub async fn video_list_head(&self) -> (Option<SystemTime>, Option<SystemTime>) {
        let row = self
            .fixture
            .admin()
            .await
            .query_one(
                &Statement::asset(
                    "SELECT earliest_baseline_effective_at, earliest_complete_effective_at
                     FROM youtube_content_channel_heads
                     WHERE channel_id = 'UC_TEST' AND observation_kind = 'video_list'",
                ),
                &[],
            )
            .await
            .expect("video list head");
        (row.get(0), row.get(1))
    }

    pub async fn live_premiere(&self) -> (String, Option<bool>) {
        let row = self
            .fixture
            .admin()
            .await
            .query_one(
                &Statement::asset(
                    "SELECT status, is_premiere FROM youtube_live_sessions WHERE video_id = 'vid-a'",
                ),
                &[],
            )
            .await
            .expect("live session premiere");
        (row.get(0), row.get(1))
    }

    pub async fn catalog(&self, video_id: &str) -> (i64, SystemTime) {
        let row = self
            .fixture
            .admin()
            .await
            .query_one(
                &Statement::asset(
                    "SELECT view_count, last_seen_at FROM youtube_videos WHERE video_id = $1 FOR UPDATE",
                ),
                &[&video_id],
            )
            .await
            .expect("catalog row");
        (row.get(0), row.get(1))
    }

    pub async fn claimed(&self) -> Vec<i64> {
        self.consumer
            .repository()
            .claim_batch(
                &super::support::claim_options(&CONTENT_KINDS),
                super::support::deadline(),
            )
            .await
            .expect("claim")
            .claims
            .iter()
            .map(|work| work.observation_id)
            .collect()
    }

    pub async fn consume_one(&self) -> i64 {
        let batch = self
            .consumer
            .repository()
            .claim_batch(
                &super::support::claim_options(&CONTENT_KINDS),
                super::support::deadline(),
            )
            .await
            .expect("claim");
        assert_eq!(batch.claims.len(), 1);
        let work = &batch.claims[0];
        self.consumer
            .consume_claim(
                &work.claim(&batch.consumer_name),
                super::support::deadline(),
            )
            .await
            .expect("consume claim");
        work.observation_id
    }

    pub async fn ready_depth(&self) -> i64 {
        let values = self
            .consumer
            .repository()
            .ready_snapshot(
                &CONTENT_KINDS,
                super::super::MAX_ATTEMPTS,
                super::support::deadline(),
            )
            .await
            .expect("ready snapshot");
        i64::try_from(values.depth).expect("depth")
    }

    pub async fn expire_claim(&self, observation_id: i64) {
        self.fixture
            .execute(
                "UPDATE source_observation_queue SET lease_expires_at = clock_timestamp() - INTERVAL '1 second' WHERE observation_id = $1",
                &[&observation_id],
            )
            .await;
    }

    pub async fn short_outboxes(&self) -> Vec<String> {
        self.fixture
            .strings(
                "SELECT payload::jsonb->>'video_id' FROM youtube_notification_outbox WHERE kind = 'NEW_SHORT' ORDER BY payload::jsonb->>'video_id'",
                &[],
            )
            .await
    }

    pub async fn publish_window(&self, ids: &[&str]) -> i64 {
        self.publish(short_window(&self.proof, CHANNEL, ids)).await
    }

    pub async fn assert_boundary(&self, missing: bool, withdrawn: bool) {
        self.catalog(VIDEO).await;
        assert_eq!(self.missing(VIDEO).await, missing, "missing");
        assert_eq!(self.withdrawn(VIDEO).await, withdrawn, "withdrawn");
        assert_eq!(self.fixture.count("youtube_notification_outbox").await, 1);
    }
}
