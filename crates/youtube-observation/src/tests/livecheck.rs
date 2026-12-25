use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::sourceobservation::{
    ChannelLiveCheckCoverageV1, ChannelLiveCheckOutcome, ChannelLiveCheckV1, Completeness,
    Continuity, Envelope, LIVE_CHECK_CONTRACT_GENERATION, LeaseProof, LiveCheckUnknownReason,
    ObservationKind, Provider, VideoAvailability, VideoAvailabilityMethod,
    VideoLiveCheckCoverageV1, VideoLiveCheckV1, marshal_payload_v1,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_youtube_canonical::model::{system_time, timestamp};

use super::live::{Live, VIDEO, ended_check, session, video_check};
use super::support::{CHANNEL, Spec, envelope};

const MINUTE: Duration = Duration::from_secs(60);
const LIVE_SESSION: &str = "youtube_live_session";
const CHANNEL_CHECK: &str = "youtube_channel_live_check";
const LIFECYCLE: &str = "SELECT session.status || ':' || head.status || ':' || COALESCE(head.end_reason, '') || ':'
        || COALESCE(head.end_candidate_kind, '') || ':' || COALESCE(head.last_live_positive_at::text, '') || ':'
        || session.last_seen_at::text
    FROM youtube_live_sessions AS session
    JOIN youtube_live_reconciliation_heads AS head USING (video_id)
    WHERE session.video_id = 'vid-a'";

fn ts(time: SystemTime) -> Timestamp {
    timestamp(time).expect("timestamp")
}

fn offset(base: SystemTime, seconds: i64) -> SystemTime {
    let delta = Duration::from_secs(seconds.unsigned_abs());
    if seconds >= 0 {
        base + delta
    } else {
        base - delta
    }
}

pub fn channel_check(proof: &LeaseProof, payload: ChannelLiveCheckV1) -> Envelope {
    let completeness = if payload.outcome == Some(ChannelLiveCheckOutcome::Unknown) {
        Completeness::Unknown
    } else {
        Completeness::Complete
    };
    let payload = marshal_payload_v1(&ChannelLiveCheckV1 {
        channel_id: CHANNEL.to_owned(),
        coverage: ChannelLiveCheckCoverageV1 {
            channel_id: CHANNEL.to_owned(),
        },
        ..payload
    })
    .expect("channel live check payload");
    let spec = Spec {
        provider: Provider::YouTubeJs,
        kind: ObservationKind::ChannelLiveCheck,
        subject: CHANNEL,
        completeness,
        continuity: Continuity::NotApplicable,
    };
    envelope(&spec, proof, payload, LIVE_CHECK_CONTRACT_GENERATION)
}

pub fn channel_page() -> ChannelLiveCheckV1 {
    ChannelLiveCheckV1 {
        outcome: Some(ChannelLiveCheckOutcome::ChannelPage),
        channel_identity_confirmed: true,
        ..ChannelLiveCheckV1::default()
    }
}

pub async fn channel_lease(live: &Live) -> LeaseProof {
    live.fixture
        .seed_additional_lease(
            &live.proof,
            ObservationKind::ChannelLiveCheck,
            CHANNEL,
            "youtubejs_channel_live_check",
        )
        .await
}

pub async fn channel_row(live: &Live) -> (String, Option<String>, Option<i64>, SystemTime) {
    let row = live
        .fixture
        .admin()
        .await
        .query_one(
            &Statement::asset(
                "SELECT outcome, unknown_reason, observation_id, effective_at
                 FROM youtube_channel_live_checks WHERE channel_id = 'UC_TEST'",
            ),
            &[],
        )
        .await
        .expect("channel live check");
    (row.get(0), row.get(1), row.get(2), row.get(3))
}

#[tokio::test]
async fn channel_live_check_stores_latest_without_touching_live_lifecycle() {
    let mut live = Live::new(Duration::ZERO).await;
    live.publish(vec![session("LIVE")]).await;
    let proof = channel_lease(&live).await;
    let before = live.text(LIFECYCLE).await;
    let id = live
        .fixture
        .consume(&live.consumer, &channel_check(&proof, channel_page()))
        .await;
    let (outcome, _, observation, effective) = channel_row(&live).await;
    assert_eq!(outcome, "CHANNEL_PAGE");
    assert_eq!(observation, Some(id));
    assert_eq!(effective, system_time(proof.scheduled_for));
    assert_eq!(live.text(LIFECYCLE).await, before);
    assert_eq!(live.fixture.count("youtube_live_pending_ends").await, 0);
    assert_eq!(live.fixture.count("youtube_live_absence_slots").await, 1);
    assert_eq!(live.fixture.decision(id, CHANNEL_CHECK).await, "APPLIED");
}

#[tokio::test]
async fn older_channel_live_check_keeps_newer_unknown() {
    let live = Live::new(Duration::ZERO).await;
    let proof = channel_lease(&live).await;
    let newer = live.fixture.advance_lease(&proof, 2 * MINUTE).await;
    let unknown = ChannelLiveCheckV1 {
        outcome: Some(ChannelLiveCheckOutcome::Unknown),
        unknown_reason: Some(LiveCheckUnknownReason::RequestFailed),
        ..ChannelLiveCheckV1::default()
    };
    live.fixture
        .consume(&live.consumer, &channel_check(&newer, unknown))
        .await;
    let older = live
        .fixture
        .advance_lease_to(&newer, ts(system_time(newer.scheduled_for) - MINUTE))
        .await;
    let older_id = live
        .fixture
        .consume(&live.consumer, &channel_check(&older, channel_page()))
        .await;
    let (outcome, reason, _, effective) = channel_row(&live).await;
    assert_eq!(outcome, "UNKNOWN");
    assert_eq!(reason.as_deref(), Some("request_failed"));
    assert_eq!(effective, system_time(newer.scheduled_for));
    assert_eq!(
        live.fixture.decision(older_id, CHANNEL_CHECK).await,
        "NOT_NEWER_RETAINED"
    );
}

#[derive(Debug)]
struct Progress {
    times_source: String,
    started_at: Option<SystemTime>,
    ended_at: Option<SystemTime>,
    head_ended_at: Option<SystemTime>,
    history_sort_at: SystemTime,
    outcome: Option<String>,
    reason: Option<String>,
    attempts: i16,
    next_attempt_at: Option<SystemTime>,
    completed: bool,
    observed_started_at: Option<SystemTime>,
    observed_ended_at: Option<SystemTime>,
}

struct Finalization {
    live: Live,
    proof: LeaseProof,
    slot: SystemTime,
}

impl Finalization {
    async fn new() -> Self {
        let live = Live::new(Duration::ZERO).await;
        let slot = system_time(live.proof.scheduled_for);
        let (started, ended, detected) =
            (offset(slot, -7200), offset(slot, -1200), offset(slot, -180));
        live.fixture
            .execute(
                "INSERT INTO youtube_live_sessions
                     (video_id, channel_id, status, title, started_at, ended_at, live_first_seen_at, last_seen_at,
                      lifecycle_origin, status_observed_at, times_source)
                 VALUES ('vid-a', 'UC_TEST', 'ENDED', 'archive', $1, $2, $1, $3, 'observed', $3, 'observed')",
                &[&started, &ended, &detected],
            )
            .await;
        let positive = offset(slot, -1500);
        live.fixture
            .execute(
                "INSERT INTO youtube_live_reconciliation_heads
                     (video_id, status, last_live_positive_at, last_live_positive_seen_at, ended_at, end_reason)
                 VALUES ('vid-a', 'ENDED', $1, $1, $2, 'EXPLICIT_END')",
                &[&positive, &ended],
            )
            .await;
        let proof = live
            .fixture
            .seed_additional_lease(
                &live.proof,
                ObservationKind::VideoLiveCheck,
                VIDEO,
                "youtubejs_video_live",
            )
            .await;
        Self { live, proof, slot }
    }

    async fn observe(&self, payload: &VideoLiveCheckV1) -> i64 {
        self.live
            .fixture
            .consume(&self.live.consumer, &video_check(&self.proof, payload))
            .await
    }

    async fn observe_at(&mut self, at: SystemTime, payload: &VideoLiveCheckV1) -> i64 {
        self.proof = self
            .live
            .fixture
            .advance_lease_to(&self.proof, ts(at - Duration::from_secs(1)))
            .await;
        self.observe(payload).await
    }

    async fn progress(&self) -> Progress {
        let row = self
            .live
            .fixture
            .admin()
            .await
            .query_one(
                &Statement::asset(
                    "SELECT session.times_source, session.started_at, session.ended_at, head.ended_at,
                            session.history_sort_at, progress.outcome, progress.reason, COALESCE(progress.attempts, 0::smallint),
                            progress.next_attempt_at, progress.completed_at IS NOT NULL,
                            progress.observed_started_at, progress.observed_ended_at
                     FROM youtube_live_sessions session
                     LEFT JOIN youtube_live_reconciliation_heads head USING (video_id)
                     LEFT JOIN youtube_live_time_finalizations progress USING (video_id)
                     WHERE session.video_id = 'vid-a'",
                ),
                &[],
            )
            .await
            .expect("finalization progress");
        Progress {
            times_source: row.get(0),
            started_at: row.get(1),
            ended_at: row.get(2),
            head_ended_at: row.get(3),
            history_sort_at: row.get(4),
            outcome: row.get(5),
            reason: row.get(6),
            attempts: row.get(7),
            next_attempt_at: row.get(8),
            completed: row.get(9),
            observed_started_at: row.get(10),
            observed_ended_at: row.get(11),
        }
    }
}

fn archive(started: SystemTime, ended: SystemTime) -> VideoLiveCheckV1 {
    VideoLiveCheckV1 {
        started_at: Some(ts(started)),
        ..ended_check(ts(ended))
    }
}

#[tokio::test]
async fn time_finalization_replaces_observed_times_with_archive_times() {
    let finalization = Finalization::new().await;
    let before = finalization.progress().await;
    let (start, end) = (
        offset(finalization.slot, -7260),
        offset(finalization.slot, -1320),
    );
    let id = finalization.observe(&archive(start, end)).await;
    let got = finalization.progress().await;
    assert_eq!(got.times_source, "provider", "{got:?}");
    assert_eq!(
        (got.started_at, got.ended_at, got.head_ended_at),
        (Some(start), Some(end), Some(end))
    );
    assert_eq!(got.history_sort_at, end);
    assert_eq!(
        (got.outcome.as_deref(), got.reason.as_deref()),
        (Some("finalized"), None)
    );
    assert!(got.completed);
    assert_eq!(
        (got.observed_started_at, got.observed_ended_at),
        (before.started_at, before.ended_at)
    );
    assert_eq!(
        finalization.live.fixture.decision(id, LIVE_SESSION).await,
        "TIME_FINALIZED"
    );
}

type PayloadAt = Box<dyn Fn(SystemTime) -> VideoLiveCheckV1>;

fn live_video_check() -> VideoLiveCheckV1 {
    VideoLiveCheckV1 {
        video_id: VIDEO.to_owned(),
        channel_id: CHANNEL.to_owned(),
        identity_confirmed: true,
        is_live: Some(true),
        is_live_now: Some(true),
        is_live_content: Some(true),
        is_private: Some(false),
        has_live_broadcast_details: Some(true),
        availability: Some(VideoAvailability::Public),
        method: Some(VideoAvailabilityMethod::PlayerPublic),
        coverage: VideoLiveCheckCoverageV1 {
            video_id: VIDEO.to_owned(),
        },
        ..VideoLiveCheckV1::default()
    }
}

#[tokio::test]
async fn time_finalization_conflicts_keep_observed_times() {
    let archive_at = |slot: SystemTime, (start, end): (i64, i64)| {
        archive(offset(slot, start - 7200), offset(slot, end - 1200))
    };
    let scenarios: [(&str, PayloadAt); 3] = [
        (
            "end_after_stored_end",
            Box::new(move |slot| archive_at(slot, (0, 601))),
        ),
        (
            "start_mismatch",
            Box::new(move |slot| archive_at(slot, (901, 0))),
        ),
        ("provider_live", Box::new(|_| live_video_check())),
    ];
    for (reason, payload) in scenarios {
        let finalization = Finalization::new().await;
        let before = finalization.progress().await;
        let id = finalization.observe(&payload(finalization.slot)).await;
        let got = finalization.progress().await;
        assert_eq!(
            (got.outcome.as_deref(), got.reason.as_deref(), got.completed),
            (Some("conflict"), Some(reason), true),
            "{got:?}"
        );
        assert_eq!(got.times_source, "observed");
        assert_eq!(
            (got.started_at, got.ended_at),
            (before.started_at, before.ended_at)
        );
        assert_eq!(
            finalization.live.fixture.decision(id, LIVE_SESSION).await,
            "TIME_CONFLICT"
        );
    }
}

fn unknown_check() -> VideoLiveCheckV1 {
    VideoLiveCheckV1 {
        video_id: VIDEO.to_owned(),
        availability: Some(VideoAvailability::Unknown),
        method: Some(VideoAvailabilityMethod::Unknown),
        unknown_reason: Some(LiveCheckUnknownReason::IdentityMissing),
        coverage: VideoLiveCheckCoverageV1 {
            video_id: VIDEO.to_owned(),
        },
        ..VideoLiveCheckV1::default()
    }
}

#[tokio::test]
async fn time_finalization_retries_unknown_on_schedule_until_exhausted() {
    let mut finalization = Finalization::new().await;
    let detected = offset(finalization.slot, -180);
    let unknown = unknown_check();
    let id = finalization.observe(&unknown).await;
    assert_eq!(
        finalization.live.fixture.decision(id, LIVE_SESSION).await,
        "TIME_ATTEMPTED"
    );
    for (attempt, delay) in [1_i16, 2, 3].into_iter().zip([1800, 10_800, 86_400]) {
        let next = offset(detected, delay);
        let got = finalization.progress().await;
        assert_eq!(
            (
                got.outcome.as_deref(),
                got.attempts,
                got.next_attempt_at,
                got.reason.as_deref()
            ),
            (
                Some("pending"),
                attempt,
                Some(next),
                Some("identity_missing")
            ),
            "{got:?}"
        );
        let early = finalization.observe_at(next - MINUTE, &unknown).await;
        assert_eq!(
            finalization
                .live
                .fixture
                .decision(early, LIVE_SESSION)
                .await,
            "KEEP_ENDED"
        );
        finalization.observe_at(next, &unknown).await;
    }
    let got = finalization.progress().await;
    assert_eq!(
        (
            got.outcome.as_deref(),
            got.attempts,
            got.reason.as_deref(),
            got.next_attempt_at
        ),
        (Some("exhausted"), 4, Some("identity_missing"), None),
        "{got:?}"
    );
    assert!(got.completed);
    assert_eq!(got.times_source, "observed");
}
