use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::{
    ChannelLiveCheckOutcome, ChannelLiveCheckV1, LeaseProof, LiveCheckUnknownReason,
    VideoAvailability,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_youtube_canonical::model::system_time;

use super::super::Graces;
use super::live::{Live, session};
use super::livekit::{live_check, started, unknown_check};
use super::support::back;

const MINUTE: Duration = Duration::from_secs(60);
const MISSING: LiveCheckUnknownReason = LiveCheckUnknownReason::IdentityMissing;
const FAILED: LiveCheckUnknownReason = LiveCheckUnknownReason::RequestFailed;

struct Unresolvable {
    live: Live,
    video: LeaseProof,
    started_at: Option<Timestamp>,
}

impl Unresolvable {
    async fn new(status: &str) -> Self {
        let mut live = Live::with_graces(Graces {
            live_unresolvable: Duration::from_mins(10),
            ..Graces::default()
        })
        .await;
        let started_at =
            (status == "LIVE").then(|| back(live.proof.scheduled_for, Duration::from_hours(1)));
        let positive = started_at.map_or_else(|| session(status), |at| started(status, at));
        live.publish(vec![positive]).await;
        let video = live.video_lease().await;
        Self {
            live,
            video,
            started_at,
        }
    }

    async fn observe(&mut self, delta: Duration, reason: LiveCheckUnknownReason) -> i64 {
        if !delta.is_zero() {
            self.video = self.live.fixture.advance_lease(&self.video, delta).await;
        }
        self.live.check(&self.video, &unknown_check(reason)).await
    }

    async fn decided(&mut self, delta: Duration, reason: LiveCheckUnknownReason) -> String {
        let id = self.observe(delta, reason).await;
        self.live.decision(id).await
    }

    async fn repeated(&mut self, delta: Duration, reason: LiveCheckUnknownReason) -> bool {
        let id = self.observe(delta, reason).await;
        self.live.is_repeat(id).await
    }

    async fn tracking(&self) -> (Option<SystemTime>, String) {
        (
            self.live.unresolvable_since().await,
            self.live.session_status().await,
        )
    }

    fn video_slot(&self) -> SystemTime {
        system_time(self.video.scheduled_for)
    }
}

#[tokio::test]
async fn unresolvable_video_retains_inside_grace_or_without_fresh_channel_negative() {
    let mut f = Unresolvable::new("LIVE").await;
    let first = Some(f.video_slot());
    assert_eq!(
        f.decided(Duration::ZERO, MISSING).await,
        "UNRESOLVABLE_TRACKED"
    );
    assert_eq!(f.tracking().await, (first, "LIVE".to_owned()));
    f.live.channel_negative(&f.video).await;
    assert_eq!(f.decided(MINUTE, MISSING).await, "UNRESOLVABLE_RETAINED");
    assert!(f.repeated(Duration::from_mins(10), MISSING).await);
    assert_eq!(f.tracking().await, (first, "LIVE".to_owned()));
}

#[tokio::test]
async fn unresolvable_video_ends_after_sustained_identity_missing_and_channel_negative() {
    let mut f = Unresolvable::new("LIVE").await;
    let first = Some(f.video_slot());
    let positive = system_time(back(f.live.proof.scheduled_for, MINUTE));
    assert_eq!(
        f.decided(Duration::ZERO, MISSING).await,
        "UNRESOLVABLE_TRACKED"
    );
    assert_eq!(
        f.decided(Duration::from_mins(10), MISSING).await,
        "UNRESOLVABLE_RETAINED"
    );
    f.live.channel_negative(&f.video).await;
    assert_eq!(f.decided(MINUTE, MISSING).await, "ENDED");
    let lifecycle = f.live.lifecycle().await;
    assert_eq!(
        (
            lifecycle.status.as_str(),
            lifecycle.head_status.as_str(),
            lifecycle.end_reason.as_str(),
            lifecycle.ended_at,
            lifecycle.live_positive_at,
            lifecycle.candidate.as_str()
        ),
        (
            "ENDED",
            "ENDED",
            "UNRESOLVABLE_VIDEO",
            first,
            Some(positive),
            ""
        )
    );
    let started_at = f
        .live
        .optional_time("SELECT started_at FROM youtube_live_sessions WHERE video_id = 'vid-a'")
        .await;
    assert_eq!(started_at, f.started_at.map(system_time));
    assert_eq!(f.live.count("youtube_notification_outbox").await, 0);
    assert_eq!(f.live.count("youtube_live_pending_ends").await, 0);
}

#[tokio::test]
async fn unresolvable_video_requires_identity_missing_and_clears_on_positive() {
    let mut f = Unresolvable::new("LIVE").await;
    assert_eq!(
        f.decided(Duration::ZERO, FAILED).await,
        "IDENTITY_UNCONFIRMED"
    );
    assert_eq!(f.live.unresolvable_since().await, None);
    assert_eq!(f.decided(MINUTE, MISSING).await, "UNRESOLVABLE_TRACKED");
    assert!(f.live.unresolvable_since().await.is_some());
    f.live.proof = f
        .live
        .fixture
        .advance_lease(&f.live.proof, Duration::from_mins(2))
        .await;
    f.live.publish(vec![session("LIVE")]).await;
    assert_eq!(f.tracking().await, (None, "LIVE".to_owned()));
}

#[tokio::test]
async fn unresolvable_upcoming_tracks_without_ending() {
    let mut f = Unresolvable::new("UPCOMING").await;
    let first = Some(f.video_slot());
    assert_eq!(
        f.decided(Duration::ZERO, MISSING).await,
        "UNRESOLVABLE_TRACKED"
    );
    assert_eq!(f.tracking().await, (first, "UPCOMING".to_owned()));
    f.video = f
        .live
        .fixture
        .advance_lease(&f.video, Duration::from_mins(11))
        .await;
    f.live.channel_negative(&f.video).await;
    assert_eq!(
        f.decided(Duration::ZERO, MISSING).await,
        "UNRESOLVABLE_RETAINED"
    );
    assert_eq!(f.tracking().await, (first, "UPCOMING".to_owned()));
    assert_eq!(f.live.count("youtube_live_pending_ends").await, 0);
    f.live.proof = f
        .live
        .fixture
        .advance_lease(&f.live.proof, Duration::from_mins(12))
        .await;
    f.live.publish(vec![session("UPCOMING")]).await;
    assert_eq!(f.tracking().await, (None, "UPCOMING".to_owned()));
}

#[tokio::test]
async fn unresolvable_upcoming_tracks_identity_mismatch_only() {
    let mut f = Unresolvable::new("UPCOMING").await;
    assert_eq!(
        f.decided(Duration::ZERO, FAILED).await,
        "IDENTITY_UNCONFIRMED"
    );
    assert_eq!(f.live.unresolvable_since().await, None);
    f.video = f.live.fixture.advance_lease(&f.video, MINUTE).await;
    let mut mismatch = live_check(VideoAvailability::Public);
    mismatch.channel_id = "UC_OTHER".to_owned();
    let id = f.live.check(&f.video, &mismatch).await;
    assert_eq!(f.live.decision(id).await, "UNRESOLVABLE_TRACKED");
    assert_eq!(
        f.tracking().await,
        (Some(f.video_slot()), "UPCOMING".to_owned())
    );
    let reason: Option<String> = f
        .live
        .fixture
        .scalar(
            "SELECT unknown_reason FROM youtube_video_availability WHERE video_id = 'vid-a'",
            &[],
        )
        .await;
    assert_eq!(reason.as_deref(), Some("identity_mismatch"));
}

fn unconfirmed_channel_checks() -> [ChannelLiveCheckV1; 2] {
    [
        ChannelLiveCheckV1 {
            outcome: Some(ChannelLiveCheckOutcome::Unknown),
            unknown_reason: Some(FAILED),
            ..ChannelLiveCheckV1::default()
        },
        ChannelLiveCheckV1 {
            outcome: Some(ChannelLiveCheckOutcome::LiveVideo),
            selected_video_id: "vid-other-live".to_owned(),
            channel_identity_confirmed: true,
            ..ChannelLiveCheckV1::default()
        },
    ]
}

#[tokio::test]
async fn unresolvable_video_requires_confirmed_channel_negative() {
    for payload in unconfirmed_channel_checks() {
        let mut f = Unresolvable::new("LIVE").await;
        assert_eq!(
            f.decided(Duration::ZERO, MISSING).await,
            "UNRESOLVABLE_TRACKED"
        );
        assert_eq!(
            f.decided(Duration::from_mins(10), MISSING).await,
            "UNRESOLVABLE_RETAINED"
        );
        f.live.channel_check(&f.video, payload).await;
        assert!(f.repeated(MINUTE, MISSING).await);
        assert_eq!(f.live.session_status().await, "LIVE");
    }
}

#[tokio::test]
async fn headless_metadata_upcoming_keeps_identity_decision() {
    let live = Live::new(Duration::ZERO).await;
    live.exec(
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, lifecycle_origin, scheduled_start_time)
         VALUES ('vid-a', 'UC_TEST', 'UPCOMING', '', 'metadata_only', $1)",
        &[&system_time(back(live.proof.scheduled_for, Duration::from_hours(1)))],
    )
    .await;
    let video = live.video_lease().await;
    let id = live.check(&video, &unknown_check(MISSING)).await;
    assert_eq!(live.decision(id).await, "IDENTITY_UNCONFIRMED");
    assert_eq!(live.count("youtube_live_reconciliation_heads").await, 0);
}
