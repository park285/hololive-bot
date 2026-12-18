use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_db::postgres::Querier;
use hololive_youtube_canonical::model::{LiveStatus, system_time};
use hololive_youtube_reconcile::live::{ConfirmedPremiereFact, merge_confirmed_premieres};
use hololive_youtube_reconcile::schedule::{Decision, Item, Session};

use super::super::consumer::live::state::load_sessions;
use super::super::consumer::live::upsert_confirmed_premiere;
use super::super::consumer::schedule::{load, persist};
use super::super::{Error, Observation};
use super::live::{Live, VIDEO, session, snapshot};
use super::schedule::{item, schedule};
use super::support::{CHANNEL, Fixture, at, proof};

const HOUR: Duration = Duration::from_hours(1);
const ORIGIN: &str = "SELECT lifecycle_origin FROM youtube_live_sessions WHERE video_id = 'vid-a'";

fn empty_observation() -> Observation {
    Observation {
        id: 1,
        envelope: schedule(
            &proof("official_schedule", "global:hololive-schedule", 1),
            item("x"),
        ),
        received_at: UNIX_EPOCH,
        attempt_count: 0,
        lease_owner: String::new(),
        lease_token: String::new(),
        lease_expires_at: UNIX_EPOCH,
        effective_at: UNIX_EPOCH,
        source_event_fallback: false,
    }
}

fn video_item() -> Item {
    Item {
        group_key: "global:hololive-schedule".to_owned(),
        provider: hololive_model::contracts::sourceobservation::Provider::HololiveOfficial,
        external_id: VIDEO.to_owned(),
        video_id: VIDEO.to_owned(),
        channel_id: String::new(),
        title: String::new(),
        scheduled_at: UNIX_EPOCH,
        ended_at: None,
        is_live: false,
        collabo_talent_names: Vec::new(),
    }
}

async fn schedule_merge(fixture: &Fixture, seen: SystemTime) -> Result<(), Error> {
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    let tx = lease.transaction().await.expect("tx");
    let (_, stored) = load(&tx, &[video_item()]).await?;
    let decision = Decision {
        sessions: vec![Session {
            video_id: VIDEO.to_owned(),
            channel_id: CHANNEL.to_owned(),
            status: LiveStatus::Upcoming,
            title: "new schedule".to_owned(),
            scheduled_start_time: None,
            last_seen_at: seen + HOUR,
            schedule_observed_at: None,
            title_observed_at: None,
        }],
        ..Decision::default()
    };
    persist(&tx, &empty_observation(), &stored, &decision).await?;
    tx.commit().await.expect("commit");
    Ok(())
}

async fn premiere_merge(fixture: &Fixture, seen: SystemTime) -> Result<(), Error> {
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    let tx = lease.transaction().await.expect("tx");
    let state = load_sessions(&tx, &[], &[VIDEO.to_owned()]).await?;
    let facts = [ConfirmedPremiereFact {
        video_id: VIDEO.to_owned(),
        channel_id: CHANNEL.to_owned(),
        title: String::new(),
        scheduled_at: None,
        effective_at: UNIX_EPOCH,
        received_at: seen + 2 * HOUR,
    }];
    for merged in &merge_confirmed_premieres(state, &facts).sessions {
        upsert_confirmed_premiere(&tx, merged).await?;
    }
    tx.commit().await.expect("commit");
    Ok(())
}

#[tokio::test]
async fn metadata_merges_preserve_observed_and_legacy_origins() {
    for origin in ["observed", "legacy_unknown"] {
        let fixture = Fixture::new().await;
        let seen = system_time(at("2026-09-01T00:00:00Z"));
        fixture
            .execute(
                "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, last_seen_at, lifecycle_origin)
                 VALUES ('vid-a', $1, 'UPCOMING', 'old', $2, $3)",
                &[&CHANNEL, &seen, &origin],
            )
            .await;
        schedule_merge(&fixture, seen)
            .await
            .expect("schedule merge");
        let after_schedule: String = fixture.scalar(ORIGIN, &[]).await;
        premiere_merge(&fixture, seen)
            .await
            .expect("premiere merge");
        let after_premiere: String = fixture.scalar(ORIGIN, &[]).await;
        let outcome = (
            after_schedule,
            after_premiere,
            fixture.count("youtube_live_reconciliation_heads").await,
        );
        assert_eq!(
            outcome,
            (origin.to_owned(), origin.to_owned(), 0),
            "{origin}"
        );
    }
}

async fn promotion_clocks(live: &Live) -> (bool, Option<SystemTime>, Option<SystemTime>) {
    let row = live
        .fixture
        .admin()
        .await
        .query_one(
            &hololive_db::postgres::Statement::asset(
                "SELECT head.last_upcoming_positive_at IS NOT NULL, session.started_at, head.last_live_positive_at
                 FROM youtube_live_sessions AS session JOIN youtube_live_reconciliation_heads AS head USING (video_id)
                 WHERE video_id = 'vid-a'",
            ),
            &[],
        )
        .await
        .expect("promotion clocks");
    (row.get(0), row.get(1), row.get(2))
}

async fn headless_counts(live: &Live) -> (String, [i64; 3]) {
    (
        live.text(ORIGIN).await,
        [
            live.count("youtube_live_reconciliation_heads").await,
            live.count("youtube_live_pending_ends").await,
            live.count("youtube_notification_outbox").await,
        ],
    )
}

type Promotion = (
    String,
    (bool, Option<SystemTime>, Option<SystemTime>),
    String,
    i64,
);

async fn absence_then_promotion(origin: &str, absences: usize, title_sql: &'static str) {
    let mut live = Live::new(Duration::ZERO).await;
    live.exec(title_sql, &[&origin]).await;
    for _ in 0..absences {
        live.publish(Vec::new()).await;
    }
    let headless = headless_counts(&live).await;
    let promoted = Box::pin(promote(&mut live)).await;
    let want: Promotion = (
        "observed".to_owned(),
        (true, None, None),
        "observed".to_owned(),
        1,
    );
    assert_eq!(
        (headless, promoted),
        ((origin.to_owned(), [0, 0, 0]), want),
        "{origin}"
    );
}

async fn promote(live: &mut Live) -> Promotion {
    live.publish(vec![session("UPCOMING")]).await;
    let upcoming = (live.text(ORIGIN).await, promotion_clocks(live).await);
    live.publish(vec![session("LIVE")]).await;
    (
        upcoming.0,
        upcoming.1,
        live.text(ORIGIN).await,
        live.count("youtube_live_reconciliation_heads").await,
    )
}

const EMPTY_TITLE: &str = "INSERT INTO youtube_live_sessions
     (video_id, channel_id, status, title, last_seen_at, scheduled_start_time, lifecycle_origin)
     VALUES ('vid-a', 'UC_TEST', 'UPCOMING', '', now() - interval '1 year', now() - interval '1 year', $1)";
const NULL_TITLE: &str = "INSERT INTO youtube_live_sessions
     (video_id, channel_id, status, title, last_seen_at, scheduled_start_time, lifecycle_origin)
     VALUES ('vid-a', 'UC_TEST', 'UPCOMING', NULL, now() - interval '1 year', now() - interval '1 year', $1)";

#[tokio::test]
async fn snapshot_absence_keeps_metadata_and_legacy_sessions_headless() {
    for origin in ["metadata_only", "legacy_unknown"] {
        Box::pin(absence_then_promotion(origin, 2, EMPTY_TITLE)).await;
    }
}

#[tokio::test]
async fn nullable_title_keeps_lifecycle_until_promotion() {
    for origin in ["metadata_only", "legacy_unknown"] {
        Box::pin(absence_then_promotion(origin, 1, NULL_TITLE)).await;
    }
}

#[tokio::test]
async fn origin_promotion_rolls_back_with_head_failure() {
    let live = Live::new(Duration::ZERO).await;
    for sql in [
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, lifecycle_origin)
         VALUES ('vid-a', 'UC_TEST', 'UPCOMING', '', 'legacy_unknown')",
        "ALTER TABLE youtube_live_reconciliation_heads ADD CONSTRAINT reject_origin_promotion CHECK (video_id <> 'vid-a')",
    ] {
        live.exec(sql, &[]).await;
    }
    live.fixture
        .publish(&snapshot(&live.proof, vec![session("LIVE")]))
        .await;
    let errors = live
        .fixture
        .consume_kinds(
            &live.consumer,
            &[hololive_model::contracts::sourceobservation::ObservationKind::LiveSnapshot],
        )
        .await;
    let outcome = (
        errors.is_empty(),
        live.text(ORIGIN).await,
        live.count("youtube_live_reconciliation_heads").await,
        live.count("source_observation_applications").await,
        live.count("youtube_notification_outbox").await,
    );
    assert_eq!(outcome, (false, "legacy_unknown".to_owned(), 0, 0, 0));
}

#[tokio::test]
async fn nullable_title_loads_as_empty_through_live_and_schedule_loaders() {
    for title in [None, Some(""), Some("live title")] {
        let fixture = Fixture::new().await;
        fixture
            .execute(
                "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, lifecycle_origin)
                 VALUES ('vid-a', 'UC_TEST', 'UPCOMING', $1, 'metadata_only')",
                &[&title],
            )
            .await;
        let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
        let tx = lease.transaction().await.expect("tx");
        let live = load_sessions(&tx, &[], &[VIDEO.to_owned()])
            .await
            .expect("live loader");
        let (scheduled, _) = load(&tx, &[video_item()]).await.expect("schedule loader");
        let loaded = (
            live.sessions[VIDEO].title.as_str(),
            live.sessions[VIDEO].lifecycle_origin.label(),
            scheduled.sessions[VIDEO].title.as_str(),
        );
        assert_eq!(
            loaded,
            (title.unwrap_or(""), "metadata_only", title.unwrap_or(""))
        );
        tx.rollback().await.expect("rollback");
    }
}
