use std::time::{Duration, SystemTime};

use hololive_db::postgres::Querier;
use hololive_model::contracts::sourceobservation::{
    Completeness, Envelope, LeaseProof, LiveSessionV1, ObservationKind, Provider,
};
use hololive_youtube_canonical::model::system_time;

use super::live::{Live, session, snapshot};
use super::live_evidence::holodex_snapshot;
use super::live_partial::finalize_roster_count;
use super::livekit::LIVE_SESSION;
use super::support::{CHANNEL, Fixture};

const HOUR: Duration = Duration::from_hours(1);
const HOLODEX_LIVE: &str = "global:holodex_live";
const PENDING_ROWS: &str = "SELECT COALESCE(string_agg(concat_ws('|', video_id, observation_id, xmin::text), ',' ORDER BY video_id), '')
                            FROM youtube_live_pending_ends";

fn ended(video_id: &str) -> LiveSessionV1 {
    LiveSessionV1 {
        video_id: video_id.to_owned(),
        ..session("ENDED")
    }
}

async fn pending_rows(fixture: &Fixture) -> String {
    fixture.scalar(PENDING_ROWS, &[]).await
}

async fn pending_xmax(fixture: &Fixture, video_id: &str) -> String {
    fixture
        .scalar(
            "SELECT xmax::text FROM youtube_live_pending_ends WHERE video_id = $1",
            &[&video_id],
        )
        .await
}

async fn pending_observation(fixture: &Fixture, video_id: &str) -> i64 {
    fixture
        .scalar(
            "SELECT observation_id FROM youtube_live_pending_ends WHERE video_id = $1",
            &[&video_id],
        )
        .await
}

async fn seed_frozen_pending(live: &Live) {
    let ended_at = system_time(live.proof.scheduled_for) - 2 * HOUR;
    let stale = system_time(live.proof.scheduled_for) - HOUR;
    let fixture = &live.fixture;
    fixture
        .execute(
            "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, started_at, ended_at, last_seen_at,
                 live_first_seen_at, lifecycle_origin, status_observed_at)
             VALUES ('ended-pending', $2, 'ENDED', 'p', $1, $1, $1, $1, 'observed', $1),
                    ('ended-bare', $2, 'ENDED', 'b', $1, $1, $1, $1, 'observed', $1)",
            &[&ended_at, &CHANNEL],
        )
        .await;
    fixture
        .execute(
            "INSERT INTO youtube_live_reconciliation_heads (video_id, status, last_live_positive_at, last_live_positive_seen_at,
                 last_end_evidence_at, ended_at, end_reason)
             VALUES ('ended-pending', 'ENDED', $1, $1, $1, $1, 'EXPLICIT_END'),
                    ('ended-bare', 'ENDED', $1, $1, $1, $1, 'EXPLICIT_END')",
            &[&ended_at],
        )
        .await;
    fixture
        .execute(
            "INSERT INTO youtube_live_pending_ends (video_id, channel_id, kind, observation_id, effective_at, received_at,
                 scheduled_for, ended_at, negative_eligible, scope_covers)
             VALUES ('ended-pending', $2, 'EXPLICIT_END', 900, $1, $1, $1, NULL, true, true),
                    ('orphan-end', $2, 'EXPLICIT_END', 901, $1, $1, $1, NULL, true, true)",
            &[&stale, &CHANNEL],
        )
        .await;
}

#[tokio::test]
async fn ended_session_pending_end_stays_frozen_while_orphan_refreshes() {
    let live = Live::new(Duration::ZERO).await;
    seed_frozen_pending(&live).await;
    let before = pending_rows(&live.fixture).await;
    let frozen_xmax = pending_xmax(&live.fixture, "ended-pending").await;
    let sessions = vec![
        ended("ended-pending"),
        ended("ended-bare"),
        ended("orphan-end"),
    ];
    let id = live
        .fixture
        .consume(&live.consumer, &snapshot(&live.proof, sessions))
        .await;
    let frozen = before
        .split(',')
        .find(|row| row.starts_with("ended-pending|"))
        .map(str::to_owned);
    let after = pending_rows(&live.fixture).await;
    let outcome = (
        live.fixture.queue_status(id).await,
        after
            .split(',')
            .find(|row| row.starts_with("ended-pending|"))
            .map(str::to_owned),
        pending_xmax(&live.fixture, "ended-pending").await,
        after.split(',').count(),
        pending_observation(&live.fixture, "orphan-end").await,
    );
    let want = (Some("PROCESSED".to_owned()), frozen, frozen_xmax, 2, id);
    assert_eq!(
        outcome, want,
        "ENDED pending frozen, ended-bare gains none, orphan refreshed"
    );
}

#[tokio::test]
async fn ended_session_candidate_pending_is_loaded_but_not_rewritten() {
    let live = Live::new(Duration::ZERO).await;
    let ended_at = system_time(live.proof.scheduled_for) - 2 * HOUR;
    for sql in [
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, started_at, ended_at, last_seen_at,
             live_first_seen_at, lifecycle_origin, status_observed_at)
         VALUES ('ended-cand', $2, 'ENDED', 'c', $1, $1, $1, $1, 'observed', $1)",
        "INSERT INTO youtube_live_pending_ends (video_id, channel_id, kind, observation_id, effective_at, received_at,
             scheduled_for, ended_at, negative_eligible, scope_covers)
         VALUES ('ended-cand', $2, 'EXPLICIT_END', 900, $1, $1, $1, NULL, true, true)",
    ] {
        live.fixture.execute(sql, &[&ended_at, &CHANNEL]).await;
    }
    live.fixture
        .execute(
            "INSERT INTO youtube_live_reconciliation_heads (video_id, status, last_live_positive_at, last_live_positive_seen_at,
                 end_candidate_kind, end_candidate_observation_id, next_end_check_at)
             VALUES ('ended-cand', 'LIVE', $1, $1, 'EXPLICIT_END', 900, NOW() + interval '100 days')",
            &[&ended_at],
        )
        .await;
    let before = pending_rows(&live.fixture).await;
    let candidate_xmax = pending_xmax(&live.fixture, "ended-cand").await;
    let id = live
        .fixture
        .consume(
            &live.consumer,
            &snapshot(&live.proof, vec![ended("ended-cand")]),
        )
        .await;
    let outcome = (
        live.fixture.queue_status(id).await,
        pending_rows(&live.fixture).await == before,
        pending_xmax(&live.fixture, "ended-cand").await == candidate_xmax,
    );
    assert_eq!(
        outcome,
        (Some("PROCESSED".to_owned()), true, false),
        "candidate pending must be locked, not rewritten"
    );
}

async fn holodex_fixture() -> (Fixture, LeaseProof) {
    let fixture = Fixture::new().await;
    let proof = fixture
        .seed_lease(
            Provider::Holodex,
            ObservationKind::LiveSnapshot,
            HOLODEX_LIVE,
            "holodex_live",
        )
        .await;
    (fixture, proof)
}

async fn start_projection(
    fixture: &Fixture,
) -> (String, Option<SystemTime>, [Option<SystemTime>; 3]) {
    let row = fixture
        .admin()
        .await
        .query_one(
            &hololive_db::postgres::Statement::asset(
                "SELECT session.status, session.scheduled_start_time, session.started_at,
                        session.live_first_seen_at, head.last_live_positive_at
                 FROM youtube_live_sessions AS session
                 LEFT JOIN youtube_live_reconciliation_heads AS head USING (video_id)
                 WHERE session.video_id = 'vid-a'",
            ),
            &[],
        )
        .await
        .expect("live start projection");
    (row.get(0), row.get(1), [row.get(2), row.get(3), row.get(4)])
}

#[tokio::test]
async fn holodex_live_without_actual_start_stays_upcoming() {
    let (fixture, proof) = holodex_fixture().await;
    let scheduled = system_time(proof.scheduled_for) + HOUR;
    let waiting_room = LiveSessionV1 {
        scheduled_at: Some(super::support::shift(proof.scheduled_for, HOUR)),
        ..session("LIVE")
    };
    let envelope = holodex_snapshot(
        &proof,
        HOLODEX_LIVE,
        Completeness::Complete,
        vec![waiting_room],
    );
    let id = fixture.consume(&fixture.consumer(), &envelope).await;
    let outcome = (
        start_projection(&fixture).await,
        fixture.count("youtube_live_reconciliation_heads").await,
        fixture
            .scalar::<String>(
                "SELECT lifecycle_origin FROM youtube_live_sessions WHERE video_id = 'vid-a'",
                &[],
            )
            .await,
        fixture.decision(id, LIVE_SESSION).await,
    );
    let want = (
        ("UPCOMING".to_owned(), Some(scheduled), [None; 3]),
        0,
        "metadata_only".to_owned(),
        "LIVE_START_UNCONFIRMED".to_owned(),
    );
    assert_eq!(outcome, want);
}

async fn converge(holodex_first: bool) {
    let (fixture, holodex) = holodex_fixture().await;
    let youtube = fixture
        .seed_additional_lease(
            &holodex,
            ObservationKind::LiveSnapshot,
            CHANNEL,
            "youtubejs_channel_live",
        )
        .await;
    finalize_roster_count(&fixture, &holodex).await;
    let consumer = fixture.consumer();
    for envelope in &provider_order(&holodex, &youtube, holodex_first) {
        fixture.consume(&consumer, envelope).await;
    }
    let started = system_time(youtube.scheduled_for);
    let projection = start_projection(&fixture).await;
    assert_eq!(
        (projection.0.as_str(), projection.2[0], projection.2[2]),
        ("LIVE", Some(started), Some(started)),
        "holodex_first={holodex_first}"
    );
}

fn provider_order(
    holodex: &LeaseProof,
    youtube: &LeaseProof,
    holodex_first: bool,
) -> [Envelope; 2] {
    let from_holodex = holodex_snapshot(
        holodex,
        HOLODEX_LIVE,
        Completeness::Complete,
        vec![session("LIVE")],
    );
    let from_youtube = snapshot(youtube, vec![session("LIVE")]);
    if holodex_first {
        [from_holodex, from_youtube]
    } else {
        [from_youtube, from_holodex]
    }
}

#[tokio::test]
async fn start_evidence_converges_across_provider_order() {
    Box::pin(converge(true)).await;
    Box::pin(converge(false)).await;
}
