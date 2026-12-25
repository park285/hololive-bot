use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::sourceobservation::{
    LeaseProof, LiveCheckUnknownReason, ObservationKind, VideoAvailability,
    VideoAvailabilityMethod, VideoLiveCheckCoverageV1, VideoLiveCheckV1,
};
use hololive_youtube_canonical::model::{system_time, timestamp};

use super::super::consumer::TIME_FINALIZATION_NEW_WINDOW;
use super::live::{Live, VIDEO, ended_check, video_check};
use super::livekit::{LIVE_SESSION, unknown_check};
use super::support::CHANNEL;

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_hours(1);
const DEFERRAL: Duration = Duration::from_mins(10);
const MAX_DEFERRALS: i16 = 12;

struct Archived {
    end_reason: Option<&'static str>,
    times_source: &'static str,
    started_at: Option<SystemTime>,
    ended_at: SystemTime,
    positive_at: Option<SystemTime>,
    detected_at: SystemTime,
}

impl Archived {
    fn new(slot: SystemTime) -> Self {
        Self {
            end_reason: Some("EXPLICIT_END"),
            times_source: "observed",
            started_at: Some(slot - 2 * HOUR),
            ended_at: slot - 20 * MINUTE,
            positive_at: Some(slot - 25 * MINUTE),
            detected_at: slot - 3 * MINUTE,
        }
    }
}

struct Harness {
    live: Live,
    proof: LeaseProof,
    slot: SystemTime,
}

#[derive(Debug, PartialEq, Eq)]
struct Row {
    times_source: String,
    ended_at: Option<SystemTime>,
    outcome: Option<String>,
    reason: Option<String>,
    attempts: i16,
    deferrals: i16,
    next_attempt_at: Option<SystemTime>,
    completed: bool,
}

impl Harness {
    async fn new(edit: impl FnOnce(&mut Archived)) -> Self {
        let live = Live::new(Duration::ZERO).await;
        let slot = system_time(live.proof.scheduled_for);
        let mut ended = Archived::new(slot);
        edit(&mut ended);
        seed(&live, &ended).await;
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
        let scheduled = timestamp(at - Duration::from_secs(1)).expect("timestamp");
        self.proof = self
            .live
            .fixture
            .advance_lease_to(&self.proof, scheduled)
            .await;
        self.observe(payload).await
    }

    async fn row(&self) -> Row {
        let row = self
            .live
            .fixture
            .admin()
            .await
            .query_one(
                &Statement::asset(
                    "SELECT session.times_source, session.ended_at, progress.outcome, progress.reason,
                            COALESCE(progress.attempts, 0::smallint), COALESCE(progress.deferrals, 0::smallint),
                            progress.next_attempt_at, progress.completed_at IS NOT NULL
                     FROM youtube_live_sessions AS session
                     LEFT JOIN youtube_live_time_finalizations AS progress USING (video_id)
                     WHERE session.video_id = 'vid-a'",
                ),
                &[],
            )
            .await
            .expect("finalization row");
        Row {
            times_source: row.get(0),
            ended_at: row.get(1),
            outcome: row.get(2),
            reason: row.get(3),
            attempts: row.get(4),
            deferrals: row.get(5),
            next_attempt_at: row.get(6),
            completed: row.get(7),
        }
    }
}

async fn seed(live: &Live, ended: &Archived) {
    live.fixture
        .execute(
            "INSERT INTO youtube_live_sessions
                 (video_id, channel_id, status, title, started_at, ended_at, live_first_seen_at, last_seen_at,
                  lifecycle_origin, status_observed_at, times_source)
             VALUES ('vid-a', 'UC_TEST', 'ENDED', 'archive', $1, $2, $1, $3, 'observed', $3, $4)",
            &[&ended.started_at, &ended.ended_at, &ended.detected_at, &ended.times_source],
        )
        .await;
    if let Some(reason) = ended.end_reason {
        live.fixture
            .execute(
                "INSERT INTO youtube_live_reconciliation_heads
                     (video_id, status, last_live_positive_at, last_live_positive_seen_at, ended_at, end_reason)
                 VALUES ('vid-a', 'ENDED', $1, $1, $2, $3)",
                &[&ended.positive_at, &ended.ended_at, &reason],
            )
            .await;
    }
}

fn archive(started: SystemTime, ended: SystemTime) -> VideoLiveCheckV1 {
    VideoLiveCheckV1 {
        started_at: Some(timestamp(started).expect("timestamp")),
        ..ended_check(timestamp(ended).expect("timestamp"))
    }
}

#[tokio::test]
async fn early_archive_still_finalizes_before_the_next_attempt_slot() {
    let mut harness = Harness::new(|_| {}).await;
    harness
        .observe(&unknown_check(LiveCheckUnknownReason::IdentityMissing))
        .await;
    let slot = harness.slot;
    harness
        .observe_at(
            slot + 5 * MINUTE,
            &archive(slot - 2 * HOUR, slot - 22 * MINUTE),
        )
        .await;
    let row = harness.row().await;
    assert_eq!(
        (row.outcome.as_deref(), row.times_source.as_str()),
        (Some("finalized"), "provider")
    );
}

#[tokio::test]
async fn request_failures_defer_separately_until_their_own_limit() {
    let mut harness = Harness::new(|_| {}).await;
    let failed = unknown_check(LiveCheckUnknownReason::RequestFailed);
    let mut at = harness.slot + Duration::from_secs(1);
    for deferral in 1..=MAX_DEFERRALS {
        if deferral == 1 {
            harness.observe(&failed).await;
        } else {
            harness.observe_at(at, &failed).await;
        }
        let row = harness.row().await;
        let got = (
            row.outcome.as_deref(),
            row.attempts,
            row.deferrals,
            row.next_attempt_at,
        );
        assert_eq!(
            got,
            (Some("pending"), 0, deferral, Some(at + DEFERRAL)),
            "deferral {deferral}"
        );
        at += DEFERRAL;
    }
    harness.observe_at(at, &failed).await;
    let row = harness.row().await;
    let got = (
        row.outcome.as_deref(),
        row.reason.as_deref(),
        row.deferrals,
        row.attempts,
    );
    assert_eq!(
        got,
        (Some("exhausted"), Some("request_failed"), MAX_DEFERRALS, 0)
    );
}

#[tokio::test]
async fn members_only_without_times_completes_as_members_only() {
    let harness = Harness::new(|_| {}).await;
    let id = harness
        .observe(&VideoLiveCheckV1 {
            video_id: VIDEO.to_owned(),
            channel_id: CHANNEL.to_owned(),
            identity_confirmed: true,
            availability: Some(VideoAvailability::MembersOnly),
            method: Some(VideoAvailabilityMethod::PlayerMembersOnly),
            coverage: VideoLiveCheckCoverageV1 {
                video_id: VIDEO.to_owned(),
            },
            ..VideoLiveCheckV1::default()
        })
        .await;
    let row = harness.row().await;
    let got = (
        row.outcome.as_deref(),
        row.completed,
        row.times_source.as_str(),
    );
    assert_eq!(got, (Some("members_only"), true, "observed"));
    assert_eq!(
        harness.live.fixture.decision(id, LIVE_SESSION).await,
        "TIME_ATTEMPTED"
    );
}

type Edit = (&'static str, fn(&mut Archived));

fn cancelled_before_live(ended: &mut Archived) {
    ended.end_reason = Some("CANCELLED_BEFORE_LIVE");
    ended.started_at = None;
    ended.positive_at = None;
}

fn already_provider(ended: &mut Archived) {
    ended.times_source = "provider";
}

fn no_live_evidence(ended: &mut Archived) {
    ended.started_at = None;
    ended.positive_at = None;
}

fn before_new_window(ended: &mut Archived) {
    ended.detected_at -= TIME_FINALIZATION_NEW_WINDOW + MINUTE;
    ended.started_at = Some(ended.detected_at - 2 * HOUR);
    ended.ended_at = ended.detected_at;
}

#[tokio::test]
async fn non_candidates_stay_ended_without_finalization_progress() {
    let edits: [Edit; 4] = [
        ("canceled before live", cancelled_before_live),
        ("already provider", already_provider),
        ("no start or live evidence", no_live_evidence),
        ("ended before new window", before_new_window),
    ];
    for (name, edit) in edits {
        let harness = Harness::new(edit).await;
        let before = harness.row().await;
        let slot = harness.slot;
        let id = harness
            .observe(&archive(slot - 2 * HOUR, slot - 4 * MINUTE))
            .await;
        let after = harness.row().await;
        let outcome = (
            harness.live.fixture.decision(id, LIVE_SESSION).await,
            harness
                .live
                .fixture
                .count("youtube_live_time_finalizations")
                .await,
            (after.times_source, after.ended_at),
        );
        assert_eq!(
            outcome,
            (
                "KEEP_ENDED".to_owned(),
                0,
                (before.times_source, before.ended_at)
            ),
            "{name}"
        );
    }
}
