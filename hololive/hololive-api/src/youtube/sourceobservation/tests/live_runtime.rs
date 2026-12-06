use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{
    Completeness, ObservationKind, VideoAvailability,
};
use hololive_shared::postgres::{Querier, Statement, Tx};

use super::super::{Claim, Error, Observation, Reconcile, Reconciled};
use super::contentkit::{Content, items, premiere};
use super::live::{Live, VIDEO, ended_check, session};
use super::livekit::live_check;
use super::schedule::{item, lease, schedule};
use super::support::{
    CHANNEL, Fixture, at, claim_options, community_envelope, community_lease, deadline,
};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_hours(1);
const DRIFT: Statement = Statement::asset(include_str!(
    "../../../../../../scripts/maintenance/queries/live_runtime_state_drift.sql"
));
const CLEAN: [i64; 3] = [0, 0, 0];

pub async fn drift(fixture: &Fixture) -> [i64; 3] {
    let row = fixture
        .admin()
        .await
        .query_one(&DRIFT, &[])
        .await
        .expect("live runtime drift");
    [row.get(0), row.get(1), row.get(2)]
}

pub async fn runtime_session(fixture: &Fixture) -> String {
    fixture
        .scalar(
            "SELECT COALESCE((SELECT COALESCE(session_status, '<null>') FROM youtube_live_runtime_state
                              WHERE video_id = 'vid-a'), '')",
            &[],
        )
        .await
}

struct Reported {
    report_all: bool,
    fail_commit: bool,
}

const INSERT_REPORTED: Statement = Statement::asset(
    "INSERT INTO youtube_live_sessions (video_id, channel_id, status, lifecycle_origin)
     VALUES ('refresh-reported', $1, 'LIVE', 'observed'), ('refresh-other', $1, 'LIVE', 'observed')",
);
const DANGLING_HEAD: Statement = Statement::asset(
    "INSERT INTO youtube_live_reconciliation_heads
     (video_id, status, end_candidate_kind, end_candidate_observation_id, next_end_check_at)
     VALUES ('refresh-reported', 'LIVE', 'EXPLICIT_END', 999999, now())",
);

impl Reconcile for Reported {
    async fn reconcile(
        &self,
        tx: &Tx<'_>,
        _observation: &Observation,
    ) -> Result<Reconciled, Error> {
        tx.execute(&INSERT_REPORTED, &[&CHANNEL])
            .await
            .map_err(Error::query("insert refreshed live sessions"))?;
        if self.fail_commit {
            tx.execute(&DANGLING_HEAD, &[])
                .await
                .map_err(Error::query("insert dangling candidate head"))?;
        }
        let mut keys = vec!["refresh-reported", "refresh-reported", "refresh-unwritten"];
        if self.report_all {
            keys.push("refresh-other");
        }
        Ok(Reconciled {
            live_runtime_video_ids: keys.into_iter().map(str::to_owned).collect(),
            ..Reconciled::default()
        })
    }
}

pub async fn claim_community(fixture: &Fixture) -> Claim {
    let proof = community_lease(fixture).await;
    fixture
        .publish(&community_envelope(&proof, &["post-1"]))
        .await;
    let batch = fixture
        .repository()
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    assert_eq!(batch.claims.len(), 1);
    batch.claims[0].claim(&batch.consumer_name)
}

async fn finalize_reported(reported: &Reported) -> (Fixture, Result<(), Error>) {
    let fixture = Fixture::new().await;
    let claim = claim_community(&fixture).await;
    let result = fixture
        .repository()
        .finalize(&claim, reported, deadline())
        .await
        .map(drop);
    (fixture, result)
}

#[tokio::test]
async fn finalize_refreshes_only_reported_live_runtime_keys() {
    for (report_all, fail_commit, rows, want_drift) in [
        (true, false, 2, CLEAN),
        (false, false, 1, [1, 0, 0]),
        (true, true, 0, CLEAN),
    ] {
        let (fixture, result) = finalize_reported(&Reported {
            report_all,
            fail_commit,
        })
        .await;
        match result {
            Err(error) => assert!(
                fail_commit && format!("{error:?}").contains("fk_youtube_live_head_pending_end"),
                "{error:?}"
            ),
            Ok(()) => assert!(!fail_commit, "dangling candidate head committed"),
        }
        let outcome = (
            fixture.count("youtube_live_runtime_state").await,
            drift(&fixture).await,
        );
        assert_eq!(
            outcome,
            (rows, want_drift),
            "report_all={report_all} fail_commit={fail_commit}"
        );
    }
}

async fn refreshed_live(
    live: &mut Live,
    sessions: Vec<hololive_shared::contracts::sourceobservation::LiveSessionV1>,
) -> String {
    live.publish(sessions).await;
    assert_eq!(
        drift(&live.fixture).await,
        CLEAN,
        "missing, extra or changed runtime rows"
    );
    runtime_session(&live.fixture).await
}

#[tokio::test]
async fn live_snapshot_writer_refreshes_runtime_state() {
    let mut live = Live::new(Duration::ZERO).await;
    let mut statuses = Vec::new();
    for sessions in [
        vec![session("UPCOMING")],
        vec![session("LIVE")],
        Vec::new(),
        Vec::new(),
    ] {
        statuses.push(Box::pin(refreshed_live(&mut live, sessions)).await);
    }
    assert_eq!(statuses, ["UPCOMING", "LIVE", "LIVE", ""]);
}

#[tokio::test]
async fn schedule_writer_refreshes_runtime_state() {
    let fixture = Fixture::new().await;
    let consumer = fixture.consumer();
    let mut proof = lease(&fixture).await;
    for title in ["Official", "Official retitled"] {
        fixture
            .consume(&consumer, &schedule(&proof, item(title)))
            .await;
        let outcome = (drift(&fixture).await, runtime_session(&fixture).await);
        assert_eq!(outcome, (CLEAN, "UPCOMING".to_owned()), "{title}");
        proof = fixture.advance_lease(&proof, MINUTE).await;
    }
}

#[tokio::test]
async fn premiere_writer_refreshes_runtime_state() {
    let content = Content::new(Duration::ZERO).await;
    let mut item = premiere(
        VIDEO,
        at("2026-08-30T03:00:00Z"),
        content.proof.scheduled_for,
    );
    item.title = "Premiere title".to_owned();
    content
        .publish(items(&content.proof, Completeness::Complete, vec![item]))
        .await;
    content.consume().await;
    let outcome = (
        drift(&content.fixture).await,
        runtime_session(&content.fixture).await,
    );
    assert_eq!(outcome, (CLEAN, "UPCOMING".to_owned()));
}

async fn availability_set(live: &Live) -> bool {
    live.fixture
        .scalar(
            "SELECT availability_at IS NOT NULL FROM youtube_live_runtime_state WHERE video_id = 'vid-a'",
            &[],
        )
        .await
}

async fn started_live() -> Live {
    let mut live = Live::new(Duration::ZERO).await;
    live.publish(vec![session("LIVE")]).await;
    live
}

#[tokio::test]
async fn video_live_check_writer_refreshes_active_session_runtime_state() {
    let live = started_live().await;
    let video = live.video_lease().await;
    live.check(&video, &live_check(VideoAvailability::MembersOnly))
        .await;
    let members = (drift(&live.fixture).await, availability_set(&live).await);
    let video = live.fixture.advance_lease(&video, MINUTE).await;
    live.check(&video, &ended_check(video.scheduled_for)).await;
    let ended = (
        drift(&live.fixture).await,
        runtime_session(&live.fixture).await,
    );
    assert_eq!((members, ended), ((CLEAN, true), (CLEAN, String::new())));
}

#[tokio::test]
async fn video_live_check_not_newer_availability_keeps_runtime_state() {
    let live = started_live().await;
    let video = live.video_lease().await;
    let newer = live.fixture.advance_lease(&video, 2 * MINUTE).await;
    live.check(&newer, &live_check(VideoAvailability::Public))
        .await;
    let older_at = super::support::back(newer.scheduled_for, MINUTE);
    let older = live.fixture.advance_lease_to(&newer, older_at).await;
    let older_id = live
        .check(&older, &live_check(VideoAvailability::MembersOnly))
        .await;
    let outcome = (
        drift(&live.fixture).await,
        live.fixture
            .decision(older_id, "youtube_video_availability")
            .await,
    );
    assert_eq!(outcome, (CLEAN, "NOT_NEWER_RETAINED".to_owned()));
}

#[tokio::test]
async fn live_end_finalizer_refreshes_runtime_state() {
    let mut live = Live::new(HOUR).await;
    live.publish(vec![session("LIVE")]).await;
    live.publish(vec![session("ENDED")]).await;
    assert_eq!(runtime_session(&live.fixture).await, "LIVE");
    live.fixture
        .execute(
            "UPDATE youtube_live_reconciliation_heads
             SET last_live_positive_seen_at = NOW() - INTERVAL '2 hours', next_end_check_at = NOW()
             WHERE video_id = $1",
            &[&VIDEO],
        )
        .await;
    let processed = live
        .fixture
        .repository()
        .finalize_next_due_live_end(HOUR, deadline())
        .await
        .expect("finalize live end");
    let outcome = (
        processed,
        drift(&live.fixture).await,
        runtime_session(&live.fixture).await,
    );
    assert_eq!(outcome, (true, CLEAN, String::new()));
}
