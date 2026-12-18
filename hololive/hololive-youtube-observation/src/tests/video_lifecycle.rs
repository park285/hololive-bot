use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::sourceobservation::{
    LiveCheckUnknownReason, VideoAvailability, VideoAvailabilityMethod, VideoLiveCheckV1,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_youtube_canonical::model::system_time;

use super::live::{Live, ended_check};
use super::livekit::{lagged_positive, unknown_check, unobserved};
use super::support::{back, deadline, shift};

const MINUTE: Duration = Duration::from_secs(60);
const STARTS: &str =
    "SELECT concat_ws('|', session.started_at IS NULL, session.live_first_seen_at IS NULL,
        head.last_upcoming_positive_at IS NULL, head.last_live_positive_at IS NULL)
    FROM youtube_live_sessions session JOIN youtube_live_reconciliation_heads head USING (video_id)
    WHERE video_id = 'vid-a'";

#[tokio::test]
async fn unobserved_end_settles_without_start_or_notification() {
    for origin in ["metadata_only", "legacy_unknown"] {
        let (live, proof) = unobserved(origin, Duration::ZERO).await;
        let ended = back(proof.scheduled_for, MINUTE);
        let id = live.check(&proof, &ended_check(ended)).await;
        let lifecycle = live.lifecycle().await;
        assert_eq!(
            (
                lifecycle.status.as_str(),
                lifecycle.head_status.as_str(),
                lifecycle.ended_at
            ),
            ("ENDED", "ENDED", Some(system_time(ended))),
            "{origin}"
        );
        assert_eq!(live.origin().await, "observed");
        assert_eq!(live.text(STARTS).await, "t|t|t|t");
        assert_eq!(live.decision(id).await, "ENDED");
        assert_eq!(live.count("youtube_notification_outbox").await, 0);
        assert_eq!(live.count("youtube_live_pending_ends").await, 0);
    }
}

#[tokio::test]
async fn waiting_state_requires_new_schedule_proof() {
    for confirmed in [false, true] {
        let (live, proof) = unobserved("legacy_unknown", Duration::ZERO).await;
        let mut payload = ended_check(proof.scheduled_for);
        payload.ended_at = None;
        payload.is_upcoming = Some(true);
        if confirmed {
            payload.waiting_state_confirmed = Some(true);
            payload.scheduled_at = Some(shift(proof.scheduled_for, Duration::from_hours(1)));
        }
        live.check(&proof, &payload).await;
        let (origin, heads) = if confirmed {
            ("observed", 1)
        } else {
            ("legacy_unknown", 0)
        };
        assert_eq!(live.origin().await, origin);
        assert_eq!(live.count("youtube_live_reconciliation_heads").await, heads);
        let reviewable: bool = live
            .fixture
            .scalar(
                "SELECT reviewable FROM youtube_live_review_snapshot('vid-a')",
                &[],
            )
            .await;
        assert_ne!(reviewable, confirmed);
    }
}

const SCENARIOS: [&str; 6] = [
    "channel mismatch",
    "private only",
    "missing end",
    "newer positive",
    "positive after end",
    "newer pending",
];

async fn seed_scenario(live: &Live, scenario: &str, slot: SystemTime) {
    let sql = match scenario {
        "newer positive" => {
            "INSERT INTO youtube_live_reconciliation_heads (video_id, status, last_upcoming_positive_at, last_upcoming_positive_seen_at)
             VALUES ('vid-a', 'UPCOMING', $1, $1)"
        }
        "positive after end" => {
            "INSERT INTO youtube_live_reconciliation_heads (video_id, status, last_upcoming_positive_at, last_upcoming_positive_seen_at)
             VALUES ('vid-a', 'UPCOMING', $1::timestamptz - interval '90 seconds', now())"
        }
        "newer pending" => {
            "INSERT INTO youtube_live_pending_ends
                 (video_id, channel_id, kind, observation_id, effective_at, received_at, scheduled_for, negative_eligible, scope_covers)
             VALUES ('vid-a', 'UC_TEST', 'EXPLICIT_END', 900001, $1, $1, $1, true, true)"
        }
        _ => return,
    };
    live.exec(sql, &[&(slot + MINUTE)]).await;
}

fn scenario_payload(scenario: &str, ended: Timestamp) -> VideoLiveCheckV1 {
    let mut payload = ended_check(ended);
    match scenario {
        "channel mismatch" => payload.channel_id = "UC_OTHER".to_owned(),
        "private only" => {
            payload.ended_at = None;
            payload.is_private = Some(true);
            payload.availability = Some(VideoAvailability::PublicUnavailable);
            payload.method = Some(VideoAvailabilityMethod::PlayerPrivate);
        }
        "missing end" => payload.ended_at = None,
        _ => {}
    }
    payload
}

#[tokio::test]
async fn unobserved_session_rejects_ambiguous_or_older_facts() {
    for scenario in SCENARIOS {
        let grace = if scenario == "positive after end" {
            Duration::from_hours(1)
        } else {
            Duration::ZERO
        };
        let (live, proof) = unobserved("legacy_unknown", grace).await;
        seed_scenario(&live, scenario, system_time(proof.scheduled_for)).await;
        let id = live
            .check(
                &proof,
                &scenario_payload(scenario, back(proof.scheduled_for, MINUTE)),
            )
            .await;
        assert_eq!(live.origin().await, "legacy_unknown", "{scenario}");
        assert_eq!(live.session_status().await, "UPCOMING", "{scenario}");
        if scenario == "positive after end" {
            assert_eq!(live.decision(id).await, "INVALID_END_TIMELINE");
        }
        assert_eq!(live.count("youtube_notification_outbox").await, 0);
    }
}

#[tokio::test]
async fn unobserved_end_accepts_lagged_positive_after_grace() {
    let (live, proof) = unobserved("metadata_only", Duration::from_mins(2)).await;
    let ended = back(proof.scheduled_for, Duration::from_mins(20));
    let lagged = system_time(ended) + MINUTE;
    live.exec(
        "INSERT INTO youtube_live_reconciliation_heads (video_id, status, last_upcoming_positive_at, last_upcoming_positive_seen_at)
         VALUES ('vid-a', 'UPCOMING', $1, $1)",
        &[&lagged],
    )
    .await;
    let id = live.check(&proof, &ended_check(ended)).await;
    let lifecycle = live.lifecycle().await;
    assert_eq!(
        (
            lifecycle.status.as_str(),
            lifecycle.head_status.as_str(),
            lifecycle.ended_at,
            lifecycle.end_reason.as_str()
        ),
        ("ENDED", "ENDED", Some(system_time(ended)), "EXPLICIT_END")
    );
    let started = live
        .optional_time("SELECT started_at FROM youtube_live_sessions WHERE video_id = 'vid-a'")
        .await;
    assert_eq!(started, None);
    assert_eq!(live.origin().await, "observed");
    assert_eq!(live.decision(id).await, "ENDED");
    assert_eq!(live.count("youtube_notification_outbox").await, 0);
    assert_eq!(live.count("youtube_live_pending_ends").await, 0);
}

#[tokio::test]
async fn live_end_accepts_positive_after_ended_at() {
    for lagged_upcoming in [false, true] {
        let (live, proof, ended) = lagged_positive(Duration::ZERO).await;
        if lagged_upcoming {
            let at = system_time(back(proof.scheduled_for, Duration::from_secs(1)));
            live.exec(
                "UPDATE youtube_live_reconciliation_heads
                 SET last_upcoming_positive_at = $1, last_upcoming_positive_seen_at = $1 WHERE video_id = 'vid-a'",
                &[&at],
            )
            .await;
        }
        let id = live.check(&proof, &ended_check(ended)).await;
        let lifecycle = live.lifecycle().await;
        assert_eq!(
            (
                lifecycle.status.as_str(),
                lifecycle.head_status.as_str(),
                lifecycle.ended_at,
                lifecycle.end_reason.as_str()
            ),
            ("ENDED", "ENDED", Some(system_time(ended)), "EXPLICIT_END"),
            "lagged upcoming {lagged_upcoming}"
        );
        assert_eq!(live.decision(id).await, "ENDED");
        assert_eq!(live.count("youtube_live_pending_ends").await, 0);
        assert_eq!(live.count("youtube_notification_outbox").await, 0);
    }
}

#[tokio::test]
async fn live_end_waits_for_grace_after_lagged_positive() {
    let grace = Duration::from_hours(1);
    let (live, proof, ended) = lagged_positive(grace).await;
    let id = live.check(&proof, &ended_check(ended)).await;
    let seen = live
        .optional_time("SELECT last_live_positive_seen_at FROM youtube_live_reconciliation_heads WHERE video_id = 'vid-a'")
        .await
        .expect("seen");
    let next = live
        .optional_time("SELECT next_end_check_at FROM youtube_live_reconciliation_heads WHERE video_id = 'vid-a'")
        .await;
    let lifecycle = live.lifecycle().await;
    assert_eq!(
        (lifecycle.status.as_str(), lifecycle.candidate.as_str()),
        ("LIVE", "EXPLICIT_END")
    );
    assert_eq!(next, Some(seen + grace));
    let (_, observation, effective, pending_end) = live.pending_end().await;
    assert_eq!(
        (observation, effective, pending_end),
        (
            id,
            system_time(proof.scheduled_for),
            Some(system_time(ended))
        )
    );
    assert_eq!(live.decision(id).await, "END_CANDIDATE");
    live.exec(
        "UPDATE youtube_live_reconciliation_heads
         SET last_live_positive_seen_at = NOW() - INTERVAL '2 hours', next_end_check_at = NOW() WHERE video_id = 'vid-a'",
        &[],
    )
    .await;
    let processed = live
        .fixture
        .repository()
        .finalize_next_due_live_end(grace, deadline())
        .await
        .expect("finalize due");
    assert!(processed);
    let lifecycle = live.lifecycle().await;
    assert_eq!(
        (
            lifecycle.status.as_str(),
            lifecycle.head_status.as_str(),
            lifecycle.ended_at
        ),
        ("ENDED", "ENDED", Some(system_time(ended)))
    );
    assert_eq!(live.count("youtube_live_pending_ends").await, 0);
    assert_eq!(live.count("youtube_notification_outbox").await, 0);
}

#[tokio::test]
async fn live_end_retains_positive_at_check_time() {
    let (live, proof, ended) = lagged_positive(Duration::ZERO).await;
    live.exec(
        "UPDATE youtube_live_reconciliation_heads SET last_live_positive_at = $1 WHERE video_id = 'vid-a'",
        &[&system_time(proof.scheduled_for)],
    )
    .await;
    let before = live.lifecycle().await;
    let id = live.check(&proof, &ended_check(ended)).await;
    assert_eq!(live.lifecycle().await, before);
    assert_eq!(live.decision(id).await, "NEWER_END_EVIDENCE_RETAINED");
    assert_eq!(live.count("youtube_live_pending_ends").await, 0);
    assert_eq!(live.count("youtube_notification_outbox").await, 0);
}

async fn record_review(live: &Live, digest: &str) -> bool {
    live.fixture
        .admin()
        .await
        .execute(
            &Statement::asset(
                "SELECT record_youtube_live_review('10000000-0000-0000-0000-000000000001', 'vid-a', $1, 'test-operator', '검증된 UNKNOWN 검토 종료')",
            ),
            &[&digest],
        )
        .await
        .is_ok()
}

async fn try_admin(live: &Live, sql: &'static str) -> bool {
    live.fixture
        .admin()
        .await
        .execute(&Statement::asset(sql), &[])
        .await
        .is_ok()
}

const SNAPSHOT: &str = "SELECT snapshot_sha256 FROM youtube_live_review_snapshot('vid-a')";

#[tokio::test]
async fn unknown_review_cas_and_new_facts_invalidate_receipt() {
    let (live, proof) = unobserved("legacy_unknown", Duration::ZERO).await;
    live.check(
        &proof,
        &unknown_check(LiveCheckUnknownReason::IdentityMissing),
    )
    .await;
    let stale = live.text(SNAPSHOT).await;
    live.exec(
        "UPDATE youtube_live_sessions SET title = 'changed snapshot' WHERE video_id = 'vid-a'",
        &[],
    )
    .await;
    assert!(!record_review(&live, &stale).await);
    let current = live.text(SNAPSHOT).await;
    assert!(record_review(&live, &current).await);
    assert_eq!(live.count("youtube_live_review_receipts").await, 1);
    assert_eq!(live.origin().await, "legacy_unknown");
    assert_eq!(live.count("youtube_live_reconciliation_heads").await, 0);
    assert!(
        !try_admin(
            &live,
            "UPDATE youtube_live_review_receipts SET reason = 'rewritten' WHERE video_id = 'vid-a'"
        )
        .await
    );
    assert!(
        !try_admin(
            &live,
            "DELETE FROM youtube_live_review_receipts WHERE video_id = 'vid-a'"
        )
        .await
    );
    let proof = live.fixture.advance_lease(&proof, MINUTE).await;
    live.check(
        &proof,
        &ended_check(back(proof.scheduled_for, Duration::from_secs(1))),
    )
    .await;
    let exempted: bool = live
        .fixture
        .scalar(
            "SELECT reviewed_at IS NOT NULL FROM youtube_live_review_current_receipt('vid-a')",
            &[],
        )
        .await;
    assert!(!exempted);
    assert_eq!(live.origin().await, "observed");
    assert_eq!(live.count("youtube_live_review_receipts").await, 1);
    assert_eq!(live.count("youtube_notification_outbox").await, 0);
}
