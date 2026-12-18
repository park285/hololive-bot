use std::time::{Duration, SystemTime};

use hololive_collector_core::collection::Revoked;
use hololive_collector_lease::publish;
use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::sourceobservation::{
    ChannelLiveCheckOutcome, ChannelLiveCheckV1, LeaseProof, LiveCheckUnknownReason,
    VideoAvailability, VideoAvailabilityMethod, VideoLiveCheckV1,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_youtube_canonical::model::system_time;

use super::live::{Live, ended_check, session};
use super::livecheck::{channel_check, channel_lease, channel_page, channel_row};
use super::livekit::{live_check, unknown_check};
use super::support::{back, deadline, shift};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_hours(1);
const CHANNEL_CHECK: &str = "youtube_channel_live_check";

#[derive(Debug, PartialEq, Eq)]
struct AvailabilityRow {
    channel_id: String,
    availability: String,
    unknown_reason: Option<String>,
    identity_confirmed: bool,
    observation_id: Option<i64>,
    effective_at: SystemTime,
}

async fn availability(live: &Live) -> AvailabilityRow {
    let row = live
        .fixture
        .admin()
        .await
        .query_one(
            &Statement::asset(
                "SELECT channel_id, availability, unknown_reason, identity_confirmed, observation_id, effective_at
                 FROM youtube_video_availability WHERE video_id = 'vid-a'",
            ),
            &[],
        )
        .await
        .expect("video availability");
    AvailabilityRow {
        channel_id: row.get(0),
        availability: row.get(1),
        unknown_reason: row.get(2),
        identity_confirmed: row.get(3),
        observation_id: row.get(4),
        effective_at: row.get(5),
    }
}

async fn started_video(grace: Duration) -> (Live, LeaseProof, LeaseProof) {
    let mut live = Live::new(grace).await;
    let started = live.proof.clone();
    live.publish(vec![session("LIVE")]).await;
    let video = live.video_lease().await;
    (live, started, video)
}

async fn ended_session(grace: Duration) -> (Live, LeaseProof) {
    let mut live = Live::new(grace).await;
    live.publish(vec![session("LIVE")]).await;
    live.publish(vec![session("ENDED")]).await;
    let video = live.video_lease().await;
    (live, video)
}

#[tokio::test]
async fn channel_live_check_under_snapshot_job_lease_is_rejected() {
    let live = Live::new(Duration::ZERO).await;
    channel_lease(&live).await;
    let published = live
        .fixture
        .try_publish_all(vec![channel_check(&live.proof, channel_page())])
        .await;
    assert!(
        matches!(
            published,
            Err(publish::Error::Revoked(Revoked::TargetDisabled))
        ),
        "{published:?}"
    );
    assert_eq!(live.fixture.count("source_observations").await, 0);
}

async fn move_channel_clock(live: &Live, at: Timestamp, clear_observation: bool) {
    live.fixture
        .execute(
            "UPDATE youtube_channel_live_checks
             SET scheduled_for = $2, effective_at = $2,
                 observation_id = CASE WHEN $3::boolean THEN NULL ELSE observation_id END
             WHERE channel_id = $1",
            &[
                &super::support::CHANNEL,
                &system_time(at),
                &clear_observation,
            ],
        )
        .await;
}

async fn channel_observe(
    live: &Live,
    proof: &LeaseProof,
    payload: ChannelLiveCheckV1,
    clear: Option<bool>,
) -> i64 {
    let id = live.fixture.publish(&channel_check(proof, payload)).await;
    if let Some(clear_observation) = clear {
        move_channel_clock(live, proof.scheduled_for, clear_observation).await;
    }
    live.consume_checks().await;
    id
}

#[tokio::test]
async fn same_effective_time_channel_checks_order_by_observation() {
    let live = Live::new(Duration::ZERO).await;
    let mut proof = channel_lease(&live).await;
    channel_observe(&live, &proof, channel_page(), None).await;
    proof = live.fixture.advance_lease(&proof, MINUTE).await;
    let upcoming = ChannelLiveCheckV1 {
        outcome: Some(ChannelLiveCheckOutcome::UpcomingVideo),
        selected_video_id: "vid-upcoming".to_owned(),
        channel_identity_confirmed: true,
        ..ChannelLiveCheckV1::default()
    };
    let higher_id = channel_observe(&live, &proof, upcoming, Some(false)).await;
    let higher = channel_row(&live).await;
    assert_eq!(
        (higher.0.as_str(), higher.2),
        ("UPCOMING_VIDEO", Some(higher_id))
    );
    proof = live.fixture.advance_lease(&proof, MINUTE).await;
    let unknown = ChannelLiveCheckV1 {
        outcome: Some(ChannelLiveCheckOutcome::Unknown),
        unknown_reason: Some(LiveCheckUnknownReason::StructureUnrecognized),
        ..ChannelLiveCheckV1::default()
    };
    let retained_id = channel_observe(&live, &proof, unknown, Some(true)).await;
    let retained = channel_row(&live).await;
    let outcome = (
        retained.0.as_str(),
        retained.2,
        live.fixture.decision(retained_id, CHANNEL_CHECK).await,
    );
    assert_eq!(
        outcome,
        ("UPCOMING_VIDEO", None, "NOT_NEWER_RETAINED".to_owned())
    );
}

#[tokio::test]
async fn current_live_video_check_refreshes_positive() {
    let (live, _, video) = started_video(Duration::ZERO).await;
    live.check(&video, &live_check(VideoAvailability::MembersOnly))
        .await;
    let lifecycle = live.lifecycle().await;
    let outcome = (
        lifecycle.status.as_str(),
        lifecycle.live_positive_at,
        live.count("youtube_live_absence_slots").await,
    );
    assert_eq!(outcome, ("LIVE", Some(system_time(video.scheduled_for)), 1));
}

struct Untrusted {
    name: &'static str,
    payload: fn(&LeaseProof) -> VideoLiveCheckV1,
    availability: &'static str,
    reason: Option<&'static str>,
    identity: bool,
    decision: &'static str,
}

fn ended_before(proof: &LeaseProof) -> VideoLiveCheckV1 {
    ended_check(back(proof.scheduled_for, Duration::from_secs(30)))
}

fn channel_mismatch(proof: &LeaseProof) -> VideoLiveCheckV1 {
    VideoLiveCheckV1 {
        channel_id: "UC_OTHER".to_owned(),
        ..ended_before(proof)
    }
}

fn identity_missing(_: &LeaseProof) -> VideoLiveCheckV1 {
    unknown_check(LiveCheckUnknownReason::IdentityMissing)
}

fn private_live(_: &LeaseProof) -> VideoLiveCheckV1 {
    live_check(VideoAvailability::PublicUnavailable)
}

fn contradictory_end(proof: &LeaseProof) -> VideoLiveCheckV1 {
    VideoLiveCheckV1 {
        availability: Some(VideoAvailability::Unknown),
        method: Some(VideoAvailabilityMethod::Unknown),
        unknown_reason: Some(LiveCheckUnknownReason::ContradictoryFields),
        ..ended_before(proof)
    }
}

fn not_live_without_end(proof: &LeaseProof) -> VideoLiveCheckV1 {
    VideoLiveCheckV1 {
        ended_at: None,
        ..ended_before(proof)
    }
}

const UNTRUSTED: [Untrusted; 5] = [
    Untrusted {
        name: "canonical channel mismatch",
        payload: channel_mismatch,
        availability: "UNKNOWN",
        reason: Some("identity_mismatch"),
        identity: false,
        decision: "IDENTITY_MISMATCH",
    },
    Untrusted {
        name: "identity missing",
        payload: identity_missing,
        availability: "UNKNOWN",
        reason: Some("identity_missing"),
        identity: false,
        decision: "UNRESOLVABLE_TRACKED",
    },
    Untrusted {
        name: "private live fact alone",
        payload: private_live,
        availability: "PUBLIC_UNAVAILABLE",
        reason: None,
        identity: true,
        decision: "PUBLIC_UNAVAILABLE_NOT_POSITIVE",
    },
    Untrusted {
        name: "unknown with end facts",
        payload: contradictory_end,
        availability: "UNKNOWN",
        reason: Some("contradictory_fields"),
        identity: true,
        decision: "LIFECYCLE_UNTRUSTED",
    },
    Untrusted {
        name: "not live without end timestamp",
        payload: not_live_without_end,
        availability: "PUBLIC",
        reason: None,
        identity: true,
        decision: "NO_LIFECYCLE_FACT",
    },
];

type UntrustedOutcome = (bool, String, Option<String>, bool, String, i64, String);

async fn untrusted_case(case: &Untrusted) {
    let got = Box::pin(untrusted_outcome(case)).await;
    let want = (
        true,
        case.availability.to_owned(),
        case.reason.map(str::to_owned),
        case.identity,
        "UC_TEST".to_owned(),
        0,
        case.decision.to_owned(),
    );
    assert_eq!(got, want, "{}", case.name);
}

async fn untrusted_outcome(case: &Untrusted) -> UntrustedOutcome {
    let (live, _, video) = started_video(Duration::ZERO).await;
    let before = live.lifecycle().await;
    let id = live.check(&video, &(case.payload)(&video)).await;
    let stored = availability(&live).await;
    (
        live.lifecycle().await == before,
        stored.availability,
        stored.unknown_reason,
        stored.identity_confirmed,
        stored.channel_id,
        live.count("youtube_live_pending_ends").await,
        live.decision(id).await,
    )
}

#[tokio::test]
async fn video_check_without_trusted_lifecycle_keeps_live() {
    for case in &UNTRUSTED {
        Box::pin(untrusted_case(case)).await;
    }
}

#[tokio::test]
async fn request_failure_replaces_public_unavailable() {
    let (live, _, video) = started_video(Duration::ZERO).await;
    let private = VideoLiveCheckV1 {
        ended_at: None,
        availability: Some(VideoAvailability::PublicUnavailable),
        method: Some(VideoAvailabilityMethod::PlayerPrivate),
        is_private: Some(true),
        ..ended_check(video.scheduled_for)
    };
    live.check(&video, &private).await;
    let unavailable = availability(&live).await.availability;
    let next = live.fixture.advance_lease(&video, MINUTE).await;
    live.check(&next, &unknown_check(LiveCheckUnknownReason::RequestFailed))
        .await;
    let stored = availability(&live).await;
    let got = (
        unavailable.as_str(),
        stored.availability.as_str(),
        stored.identity_confirmed,
        stored.unknown_reason.as_deref(),
        stored.effective_at,
        live.session_status().await,
    );
    let want = (
        "PUBLIC_UNAVAILABLE",
        "UNKNOWN",
        false,
        Some("request_failed"),
        system_time(next.scheduled_for),
        "LIVE".to_owned(),
    );
    assert_eq!(got, want);
}

async fn finalize_after_grace(live: &Live) -> bool {
    live.exec(
        "UPDATE youtube_live_reconciliation_heads
         SET last_live_positive_seen_at = NOW() - INTERVAL '2 hours', next_end_check_at = NOW()
         WHERE video_id = 'vid-a'",
        &[],
    )
    .await;
    live.fixture
        .repository()
        .finalize_next_due_live_end(HOUR, deadline())
        .await
        .expect("finalize due")
}

#[tokio::test]
async fn video_check_preserves_pending_end_policy() {
    let (live, video) = ended_session(HOUR).await;
    let before = live.pending_end().await;
    live.check(
        &video,
        &unknown_check(LiveCheckUnknownReason::StructureUnrecognized),
    )
    .await;
    assert_eq!(
        live.pending_end().await,
        before,
        "UNKNOWN video check changed pending end"
    );
    let ended_at = back(live.proof.scheduled_for, Duration::from_secs(90));
    let video = live.fixture.advance_lease(&video, MINUTE).await;
    live.check(&video, &ended_check(ended_at)).await;
    let inside_grace = (live.session_status().await, live.pending_end().await.3);
    assert_eq!(
        inside_grace,
        ("LIVE".to_owned(), Some(system_time(ended_at)))
    );
    assert!(finalize_after_grace(&live).await);
    let lifecycle = live.lifecycle().await;
    assert_eq!(
        (lifecycle.status.as_str(), lifecycle.ended_at),
        ("ENDED", Some(system_time(ended_at)))
    );
}

#[tokio::test]
async fn video_check_does_not_resurrect_ended_session() {
    let (live, video) = ended_session(Duration::ZERO).await;
    let before = live.lifecycle().await;
    let id = live
        .check(&video, &live_check(VideoAvailability::Public))
        .await;
    let after = live.lifecycle().await;
    assert_eq!(
        (
            after == before,
            after.status.as_str(),
            live.decision(id).await
        ),
        (true, "ENDED", "KEEP_ENDED".to_owned())
    );
}

#[tokio::test]
async fn older_end_check_does_not_settle_newer_pending_without_timestamp() {
    let (live, started, video) = started_video(Duration::ZERO).await;
    let newer = system_time(video.scheduled_for) + MINUTE;
    live.exec(
        "INSERT INTO youtube_live_pending_ends
             (video_id, channel_id, kind, observation_id, effective_at, received_at, scheduled_for, negative_eligible, scope_covers)
         VALUES ('vid-a', 'UC_TEST', 'EXPLICIT_END', 900001, $1, $1, $1, true, true)",
        &[&newer],
    )
    .await;
    live.check(
        &video,
        &ended_check(shift(started.scheduled_for, Duration::from_secs(30))),
    )
    .await;
    let lifecycle = live.lifecycle().await;
    let pending = live.pending_end().await;
    let got = (
        lifecycle.status.as_str(),
        lifecycle.head_status.as_str(),
        lifecycle.ended_at,
        pending.2,
        pending.3,
    );
    assert_eq!(got, ("LIVE", "LIVE", None, newer, None));
}
