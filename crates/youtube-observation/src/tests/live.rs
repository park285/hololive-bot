use std::assert_matches;
use std::collections::BTreeMap;
use std::time::{Duration, Instant, UNIX_EPOCH};

use hololive_db::postgres::Querier;
use hololive_model::contracts::sourceobservation::{
    Completeness, Continuity, Envelope, GlobalChannelCoverageV1,
    LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION, LeaseProof, LiveFiltersV1, LiveSessionV1,
    LiveSnapshotQueryV1, LiveSnapshotV1, ObservationKind, Provider,
    VIDEO_LIFECYCLE_CONTRACT_GENERATION, VIDEO_LIFECYCLE_SCHEMA_VERSION, VideoAvailability,
    VideoAvailabilityMethod, VideoLiveCheckCoverageV1, VideoLiveCheckV1, marshal_payload_v1,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_youtube_canonical::model::LiveStatus;
use hololive_youtube_reconcile::live::SessionState;

use super::super::consumer::live::{load_sessions, write_session};
use super::super::{Consumer, Error, Graces};
use super::support::{CHANNEL, Fixture, Spec, envelope, versioned_envelope};

pub const VIDEO: &str = "vid-a";
const MINUTE: Duration = Duration::from_secs(60);

pub fn session(status: &str) -> LiveSessionV1 {
    LiveSessionV1 {
        video_id: VIDEO.to_owned(),
        channel_id: CHANNEL.to_owned(),
        status: status.to_owned(),
        ..LiveSessionV1::default()
    }
}

pub fn snapshot(proof: &LeaseProof, sessions: Vec<LiveSessionV1>) -> Envelope {
    let statuses: Vec<String> = ["ENDED", "LIVE", "UPCOMING"].map(str::to_owned).to_vec();
    let payload = marshal_payload_v1(&LiveSnapshotV1 {
        sessions,
        coverage: GlobalChannelCoverageV1 {
            requested_channel_ids: vec![CHANNEL.to_owned()],
            group_key: String::new(),
            filters: LiveFiltersV1 {
                statuses: statuses.clone(),
            },
        },
        query: Some(LiveSnapshotQueryV1 {
            channel_id: CHANNEL.to_owned(),
            source: "streams".to_owned(),
            statuses,
            exhausted: true,
            access_restricted: false,
            page_count: 1,
        }),
    })
    .expect("live payload");
    let spec = Spec {
        provider: Provider::YouTubeJs,
        kind: ObservationKind::LiveSnapshot,
        subject: CHANNEL,
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
    };
    envelope(
        &spec,
        proof,
        payload,
        LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION,
    )
}

pub struct Live {
    pub fixture: Fixture,
    pub consumer: Consumer,
    pub proof: LeaseProof,
}

impl Live {
    pub async fn new(grace: Duration) -> Self {
        let fixture = Fixture::new().await;
        fixture
            .execute(
                "UPDATE observation_contract_generations
                 SET current_schema_version = $1, current_generation = $2
                 WHERE provider = 'youtubejs' AND observation_kind = 'video_live_check'",
                &[
                    &VIDEO_LIFECYCLE_SCHEMA_VERSION,
                    &VIDEO_LIFECYCLE_CONTRACT_GENERATION,
                ],
            )
            .await;
        let graces = Graces {
            live: grace,
            ..Graces::default()
        };
        let consumer = Consumer::new(fixture.repository(), graces);
        let proof = fixture
            .seed_lease(
                Provider::YouTubeJs,
                ObservationKind::LiveSnapshot,
                CHANNEL,
                "youtubejs_channel_live",
            )
            .await;
        Self {
            fixture,
            consumer,
            proof,
        }
    }

    pub async fn publish(&mut self, sessions: Vec<LiveSessionV1>) {
        let envelope = snapshot(&self.proof, sessions);
        self.fixture.consume(&self.consumer, &envelope).await;
        self.proof = self.fixture.advance_lease(&self.proof, MINUTE).await;
    }

    pub async fn text(&self, sql: &'static str) -> String {
        self.fixture.scalar(sql, &[]).await
    }

    async fn status(&self) -> String {
        self.text("SELECT status FROM youtube_live_sessions WHERE video_id = 'vid-a'")
            .await
    }
}

#[tokio::test]
async fn upcoming_live_ended_persists_one_observed_session_without_notifications() {
    let mut live = Live::new(Duration::ZERO).await;
    live.publish(vec![session("UPCOMING")]).await;
    assert_eq!(
        live.text("SELECT lifecycle_origin FROM youtube_live_sessions WHERE video_id = 'vid-a'")
            .await,
        "observed"
    );
    live.publish(vec![session("LIVE")]).await;
    live.publish(vec![session("ENDED")]).await;
    assert_eq!(live.status().await, "ENDED");
    assert_eq!(live.fixture.count("youtube_notification_outbox").await, 0);
    assert_eq!(live.fixture.count("youtube_live_sessions").await, 1);
}

#[tokio::test]
async fn scoped_absence_needs_two_distinct_slots_to_end() {
    let mut live = Live::new(Duration::ZERO).await;
    live.publish(vec![session("LIVE")]).await;
    live.publish(Vec::new()).await;
    assert_eq!(live.status().await, "LIVE");
    let slots: i16 = live
        .fixture
        .scalar(
            "SELECT consecutive_absence_slots FROM youtube_live_reconciliation_heads WHERE video_id = 'vid-a'",
            &[],
        )
        .await;
    assert_eq!(slots, 1);
    live.publish(Vec::new()).await;
    assert_eq!(live.status().await, "ENDED");
}

#[tokio::test]
async fn due_finalizer_miss_requeues_into_the_future_without_livelock() {
    let mut live = Live::new(Duration::from_hours(1)).await;
    live.publish(vec![session("LIVE")]).await;
    live.publish(vec![session("ENDED")]).await;
    assert_eq!(live.status().await, "LIVE");
    live.fixture
        .execute(
            "UPDATE youtube_live_reconciliation_heads
             SET last_live_positive_seen_at = NOW(), next_end_check_at = NOW()
             WHERE video_id = 'vid-a'",
            &[],
        )
        .await;
    let repository = live.fixture.repository();
    let deadline = || Instant::now() + Duration::from_secs(30);
    let processed = repository
        .finalize_next_due_live_end(Duration::from_hours(1), deadline())
        .await
        .expect("finalize due miss");
    assert!(processed);
    assert_eq!(live.status().await, "LIVE");
    let future: bool = live
        .fixture
        .scalar(
            "SELECT next_end_check_at IS NULL OR next_end_check_at > NOW() - INTERVAL '1 second'
             FROM youtube_live_reconciliation_heads WHERE video_id = 'vid-a'",
            &[],
        )
        .await;
    assert!(future);
    let again = repository
        .finalize_next_due_live_end(Duration::from_hours(1), deadline())
        .await
        .expect("second finalize");
    assert!(!again);
}

pub fn ended_check(ended_at: Timestamp) -> VideoLiveCheckV1 {
    VideoLiveCheckV1 {
        video_id: VIDEO.to_owned(),
        channel_id: CHANNEL.to_owned(),
        identity_confirmed: true,
        is_live_now: Some(false),
        is_live_content: Some(true),
        is_private: Some(false),
        has_live_broadcast_details: Some(true),
        ended_at: Some(ended_at),
        availability: Some(VideoAvailability::Public),
        method: Some(VideoAvailabilityMethod::PlayerPublic),
        coverage: VideoLiveCheckCoverageV1 {
            video_id: VIDEO.to_owned(),
        },
        ..VideoLiveCheckV1::default()
    }
}

pub fn video_check(proof: &LeaseProof, payload: &VideoLiveCheckV1) -> Envelope {
    let completeness = if payload.availability == Some(VideoAvailability::Unknown) {
        Completeness::Unknown
    } else {
        Completeness::Partial
    };
    let spec = Spec {
        provider: Provider::YouTubeJs,
        kind: ObservationKind::VideoLiveCheck,
        subject: VIDEO,
        completeness,
        continuity: Continuity::NotApplicable,
    };
    let payload = marshal_payload_v1(payload).expect("video live check payload");
    versioned_envelope(
        &spec,
        proof,
        payload,
        VIDEO_LIFECYCLE_SCHEMA_VERSION,
        VIDEO_LIFECYCLE_CONTRACT_GENERATION,
    )
}

#[tokio::test]
async fn verified_video_end_uses_upstream_ended_at_and_records_availability() {
    let mut live = Live::new(Duration::ZERO).await;
    let started = live.proof.clone();
    live.publish(vec![session("LIVE")]).await;
    let proof = live
        .fixture
        .seed_additional_lease(
            &live.proof,
            ObservationKind::VideoLiveCheck,
            VIDEO,
            "youtubejs_video_live",
        )
        .await;
    let ended_at =
        Timestamp::new(started.scheduled_for.get() + Duration::from_secs(30)).expect("ended");
    let id = live
        .fixture
        .consume(&live.consumer, &video_check(&proof, &ended_check(ended_at)))
        .await;
    let lifecycle = live
        .text(
            "SELECT session.status || ':' || head.status || ':' || COALESCE(head.end_reason, '') || ':'
                    || to_char(session.ended_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')
             FROM youtube_live_sessions AS session
             JOIN youtube_live_reconciliation_heads AS head USING (video_id)
             WHERE session.video_id = 'vid-a'",
        )
        .await;
    assert_eq!(lifecycle, "ENDED:ENDED:EXPLICIT_END:2026-08-14T01:00:30Z");
    let row = live
        .fixture
        .admin()
        .await
        .query_one(
            &hololive_db::postgres::Statement::asset(
                "SELECT channel_id, availability, identity_confirmed, observation_id
                 FROM youtube_video_availability WHERE video_id = 'vid-a'",
            ),
            &[],
        )
        .await
        .expect("availability");
    let availability: (String, String, bool, Option<i64>) =
        (row.get(0), row.get(1), row.get(2), row.get(3));
    assert_eq!(
        availability,
        (CHANNEL.to_owned(), "PUBLIC".to_owned(), true, Some(id))
    );
    assert_eq!(live.fixture.count("youtube_live_absence_slots").await, 1);
    assert_eq!(live.fixture.count("youtube_live_pending_ends").await, 0);
}

#[tokio::test]
async fn video_live_check_without_session_creates_nothing() {
    let live = Live::new(Duration::ZERO).await;
    let proof = live
        .fixture
        .seed_additional_lease(
            &live.proof,
            ObservationKind::VideoLiveCheck,
            VIDEO,
            "youtubejs_video_live",
        )
        .await;
    let ended_at = Timestamp::new(proof.scheduled_for.get()).expect("ended");
    live.fixture
        .consume(&live.consumer, &video_check(&proof, &ended_check(ended_at)))
        .await;
    assert_eq!(live.fixture.count("youtube_live_sessions").await, 0);
    assert_eq!(live.fixture.count("youtube_video_availability").await, 0);
    assert_eq!(
        live.fixture.applications().await,
        ["youtube_video_availability:vid-a:NO_CANONICAL_SESSION".to_owned()]
    );
}

const CHANGED: &str = "changed-after-read";

async fn read_sessions(fixture: &Fixture) -> BTreeMap<String, SessionState> {
    load_video_sessions(fixture, &[CHANGED]).await
}

async fn load_video_sessions(
    fixture: &Fixture,
    video_ids: &[&str],
) -> BTreeMap<String, SessionState> {
    let lease = fixture.runtime.acquire().await.expect("runtime lease");
    let video_ids: Vec<String> = video_ids.iter().map(|&id| id.to_owned()).collect();
    load_sessions(&lease, &[], &video_ids)
        .await
        .expect("load sessions")
        .sessions
}

async fn write(
    fixture: &Fixture,
    stored: &BTreeMap<String, SessionState>,
    next: &SessionState,
) -> Result<(), Error> {
    let lease = fixture.runtime.acquire().await.expect("runtime lease");
    write_session(&lease, stored, next).await
}

#[tokio::test]
async fn live_session_write_reports_row_changed_after_read() {
    let fixture = Fixture::new().await;
    fixture
        .execute(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, last_seen_at, lifecycle_origin)
             VALUES ('changed-after-read', 'changed-channel', 'UPCOMING', NULL, date_trunc('second', NOW()), 'metadata_only')",
            &[],
        )
        .await;
    let stored = read_sessions(&fixture).await;
    let mut next = stored[CHANGED].clone();
    next.last_seen_at += MINUTE;
    write(&fixture, &stored, &next)
        .await
        .expect("unchanged row write");
    let untitled: bool = fixture
        .scalar(
            "SELECT title IS NULL FROM youtube_live_sessions WHERE video_id = 'changed-after-read'",
            &[],
        )
        .await;
    assert!(
        untitled,
        "unchanged NULL title keeps its stored representation"
    );
    let stale = read_sessions(&fixture).await;
    fixture
        .execute("UPDATE youtube_live_sessions SET status = 'ENDED' WHERE video_id = 'changed-after-read'", &[])
        .await;
    let mut next = stale[CHANGED].clone();
    next.status = LiveStatus::Live;
    for locked in [stale, BTreeMap::new()] {
        let error = write(&fixture, &locked, &next)
            .await
            .expect_err("conflicting write");
        assert_matches!(
            &error,
            Error::LiveSessionConflict { video_id, .. } if video_id == CHANGED,
            "{error}",
        );
    }
    let status: String = fixture
        .scalar(
            "SELECT status FROM youtube_live_sessions WHERE video_id = 'changed-after-read'",
            &[],
        )
        .await;
    assert_eq!(status, "ENDED");
}

#[tokio::test]
async fn loader_maps_stored_go_zero_last_seen_to_unix_epoch() {
    let fixture = Fixture::new().await;
    fixture
        .execute(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, last_seen_at, lifecycle_origin)
             VALUES ('zero-seen', 'UC_TEST', 'UPCOMING', TIMESTAMPTZ '0001-01-01 00:00:00+00', 'metadata_only'),
                    ('real-seen', 'UC_TEST', 'UPCOMING', TIMESTAMPTZ '2026-08-14 00:00:00+00', 'metadata_only')",
            &[],
        )
        .await;
    let sessions = load_video_sessions(&fixture, &["zero-seen", "real-seen"]).await;
    assert_eq!(sessions["zero-seen"].last_seen_at, UNIX_EPOCH);
    assert_eq!(
        sessions["real-seen"].last_seen_at,
        UNIX_EPOCH + Duration::from_hours(496_296)
    );
}

#[tokio::test]
async fn unix_epoch_last_seen_round_trips_through_go_zero_storage() {
    let fixture = Fixture::new().await;
    let mut session = super::super::consumer::live::headless("zero-trip", LiveStatus::Upcoming);
    session.channel_id = CHANNEL.to_owned();
    assert_eq!(session.last_seen_at, UNIX_EPOCH);
    let lease = fixture.runtime.acquire().await.expect("runtime lease");
    write_session(&lease, &BTreeMap::new(), &session)
        .await
        .expect("write session");
    let stored: bool = fixture
        .scalar(
            "SELECT last_seen_at = TIMESTAMPTZ '0001-01-01 00:00:00+00' FROM youtube_live_sessions WHERE video_id = 'zero-trip'",
            &[],
        )
        .await;
    assert!(stored);
    let sessions = load_video_sessions(&fixture, &["zero-trip"]).await;
    assert_eq!(sessions["zero-trip"].last_seen_at, UNIX_EPOCH);
}
