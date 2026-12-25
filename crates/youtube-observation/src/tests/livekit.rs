use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement, ToSql};
use hololive_model::contracts::sourceobservation::{
    ChannelLiveCheckV1, LeaseProof, LiveCheckUnknownReason, LiveSessionV1, ObservationKind,
    VideoAvailability, VideoAvailabilityMethod, VideoLiveCheckCoverageV1, VideoLiveCheckV1,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_youtube_canonical::model::system_time;

use super::super::{Consumer, Graces};
use super::live::{Live, VIDEO, session, video_check};
use super::livecheck::{channel_check, channel_page};
use super::support::{CHANNEL, back};

pub const LIVE_SESSION: &str = "youtube_live_session";
pub const LIVE_KINDS: [ObservationKind; 3] = [
    ObservationKind::LiveSnapshot,
    ObservationKind::ChannelLiveCheck,
    ObservationKind::VideoLiveCheck,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lifecycle {
    pub status: String,
    pub head_status: String,
    pub ended_at: Option<SystemTime>,
    pub end_reason: String,
    pub live_positive_at: Option<SystemTime>,
    pub candidate: String,
    pub last_seen_at: SystemTime,
}

pub fn unknown_check(reason: LiveCheckUnknownReason) -> VideoLiveCheckV1 {
    VideoLiveCheckV1 {
        video_id: VIDEO.to_owned(),
        availability: Some(VideoAvailability::Unknown),
        method: Some(VideoAvailabilityMethod::Unknown),
        unknown_reason: Some(reason),
        coverage: VideoLiveCheckCoverageV1 {
            video_id: VIDEO.to_owned(),
        },
        ..VideoLiveCheckV1::default()
    }
}

pub fn live_check(availability: VideoAvailability) -> VideoLiveCheckV1 {
    let (method, is_private) = match availability {
        VideoAvailability::Public => (VideoAvailabilityMethod::PlayerPublic, Some(false)),
        VideoAvailability::MembersOnly => (VideoAvailabilityMethod::PlayerMembersOnly, None),
        VideoAvailability::PublicUnavailable => {
            (VideoAvailabilityMethod::PlayerPrivate, Some(true))
        }
        VideoAvailability::Unknown => (VideoAvailabilityMethod::Unknown, None),
    };
    VideoLiveCheckV1 {
        video_id: VIDEO.to_owned(),
        channel_id: CHANNEL.to_owned(),
        identity_confirmed: true,
        is_live: Some(true),
        is_live_now: Some(true),
        is_live_content: Some(true),
        has_live_broadcast_details: Some(true),
        availability: Some(availability),
        method: Some(method),
        is_private,
        coverage: VideoLiveCheckCoverageV1 {
            video_id: VIDEO.to_owned(),
        },
        ..VideoLiveCheckV1::default()
    }
}

pub fn started(status: &str, started_at: Timestamp) -> LiveSessionV1 {
    LiveSessionV1 {
        started_at: Some(started_at),
        ..session(status)
    }
}

impl Live {
    pub async fn with_graces(graces: Graces) -> Self {
        let mut live = Self::new(graces.live).await;
        live.consumer = Consumer::new(live.fixture.repository(), graces);
        live
    }

    pub async fn video_lease(&self) -> LeaseProof {
        self.fixture
            .seed_additional_lease(
                &self.proof,
                ObservationKind::VideoLiveCheck,
                VIDEO,
                "youtubejs_video_live",
            )
            .await
    }

    pub async fn consume_checks(&self) {
        let errors = self
            .fixture
            .consume_kinds(&self.consumer, &LIVE_KINDS)
            .await;
        assert!(errors.is_empty(), "{errors:?}");
    }

    pub async fn check(&self, proof: &LeaseProof, payload: &VideoLiveCheckV1) -> i64 {
        let id = self.fixture.publish(&video_check(proof, payload)).await;
        self.consume_checks().await;
        id
    }

    pub async fn channel_check(&self, base: &LeaseProof, payload: ChannelLiveCheckV1) -> i64 {
        let proof = self
            .fixture
            .seed_additional_lease(
                base,
                ObservationKind::ChannelLiveCheck,
                CHANNEL,
                "youtubejs_channel_live_check",
            )
            .await;
        let id = self.fixture.publish(&channel_check(&proof, payload)).await;
        self.consume_checks().await;
        id
    }

    pub async fn channel_negative(&self, base: &LeaseProof) -> i64 {
        self.channel_check(base, channel_page()).await
    }

    pub async fn decision(&self, id: i64) -> String {
        self.fixture.decision(id, LIVE_SESSION).await
    }

    pub async fn optional_time(&self, sql: &'static str) -> Option<SystemTime> {
        self.fixture.scalar(sql, &[]).await
    }

    pub async fn origin(&self) -> String {
        self.text("SELECT lifecycle_origin FROM youtube_live_sessions WHERE video_id = 'vid-a'")
            .await
    }

    pub async fn session_status(&self) -> String {
        self.text("SELECT status FROM youtube_live_sessions WHERE video_id = 'vid-a'")
            .await
    }

    pub async fn unresolvable_since(&self) -> Option<SystemTime> {
        self.optional_time("SELECT unresolvable_since FROM youtube_live_reconciliation_heads WHERE video_id = 'vid-a'")
            .await
    }

    pub async fn count(&self, table: &'static str) -> i64 {
        self.fixture.count(table).await
    }

    pub async fn exec(&self, sql: &'static str, params: &[&(dyn ToSql + Sync)]) -> u64 {
        self.fixture.execute(sql, params).await
    }

    pub async fn lifecycle(&self) -> Lifecycle {
        let row = self
            .fixture
            .admin()
            .await
            .query_one(
                &Statement::asset(
                    "SELECT session.status, head.status, session.ended_at, COALESCE(head.end_reason, ''),
                            head.last_live_positive_at, COALESCE(head.end_candidate_kind, ''), session.last_seen_at
                     FROM youtube_live_sessions AS session
                     JOIN youtube_live_reconciliation_heads AS head USING (video_id)
                     WHERE session.video_id = 'vid-a'",
                ),
                &[],
            )
            .await
            .expect("video lifecycle");
        Lifecycle {
            status: row.get(0),
            head_status: row.get(1),
            ended_at: row.get(2),
            end_reason: row.get(3),
            live_positive_at: row.get(4),
            candidate: row.get(5),
            last_seen_at: row.get(6),
        }
    }

    pub async fn pending_end(&self) -> (String, i64, SystemTime, Option<SystemTime>) {
        let row = self
            .fixture
            .admin()
            .await
            .query_one(
                &Statement::asset(
                    "SELECT kind, observation_id, effective_at, ended_at FROM youtube_live_pending_ends WHERE video_id = 'vid-a'",
                ),
                &[],
            )
            .await
            .expect("pending end");
        (row.get(0), row.get(1), row.get(2), row.get(3))
    }

    pub async fn is_repeat(&self, observation_id: i64) -> bool {
        let row = self
            .fixture
            .admin()
            .await
            .query_one(
                &Statement::asset(
                    "SELECT EXISTS (SELECT 1 FROM source_observation_repeats WHERE observation_id = $1)
                        AND NOT EXISTS (SELECT 1 FROM source_observation_applications WHERE observation_id = $1)",
                ),
                &[&observation_id],
            )
            .await
            .expect("repeat");
        row.get(0)
    }

    pub async fn seed_unobserved(&self, origin: &str) {
        self.exec(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, scheduled_start_time, lifecycle_origin)
             VALUES ('vid-a', 'UC_TEST', 'UPCOMING', NULL, now() - interval '1 year', $1)",
            &[&origin],
        )
        .await;
    }
}

pub async fn unobserved(origin: &str, grace: Duration) -> (Live, LeaseProof) {
    let live = Live::new(grace).await;
    live.seed_unobserved(origin).await;
    let proof = live.video_lease().await;
    (live, proof)
}

pub async fn lagged_positive(grace: Duration) -> (Live, LeaseProof, Timestamp) {
    let mut live = Live::new(grace).await;
    let positive_at = live.proof.scheduled_for;
    live.publish(vec![started(
        "LIVE",
        back(positive_at, Duration::from_hours(2)),
    )])
    .await;
    let ended_at = back(positive_at, Duration::from_secs(30));
    let lifecycle = live.lifecycle().await;
    assert_eq!(lifecycle.status, "LIVE");
    assert!(lifecycle.live_positive_at > Some(system_time(ended_at)));
    let proof = live.video_lease().await;
    (live, proof, ended_at)
}
