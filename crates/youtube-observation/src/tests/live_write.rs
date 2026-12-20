use std::collections::BTreeMap;
use std::time::Duration;

use hololive_db::postgres::{Querier, Statement};
use hololive_youtube_canonical::model::{LiveStatus, system_time};
use hololive_youtube_reconcile::live::{Decision, LifecycleOrigin, SessionState};

use super::super::consumer::live::{persist_decision, write_session};
use super::support::{CHANNEL, Fixture, at};

const SESSIONS: usize = 129;

fn observed(video_id: &str) -> SessionState {
    let seen = system_time(at("2026-10-12T09:00:00Z"));
    let mut session = SessionState::new(video_id, LiveStatus::Upcoming, seen);
    session.channel_id = CHANNEL.to_owned();
    session.lifecycle_origin = LifecycleOrigin::Observed;
    session.title = "예정 방송".to_owned();
    session.scheduled_start_time = Some(seen + Duration::from_hours(1));
    session.status_observed_at = Some(seen);
    session.schedule_observed_at = Some(seen);
    session.title_observed_at = Some(seen);
    session.present = false;
    session
}

fn wide_decision() -> Decision {
    Decision {
        sessions: (0..SESSIONS)
            .map(|index| observed(&format!("batch-{index:03}")))
            .collect(),
        pending_ends: Vec::new(),
        absence_slot: None,
        applications: Vec::new(),
    }
}

async fn persist_wide(fixture: &Fixture) -> bool {
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    let tx = lease.transaction().await.expect("tx");
    let mut decision = wide_decision();
    if persist_decision(&tx, &BTreeMap::new(), &mut decision)
        .await
        .is_err()
    {
        tx.rollback().await.expect("rollback");
        return false;
    }
    tx.commit().await.expect("commit");
    true
}

#[tokio::test]
async fn live_decision_failure_rolls_back_every_earlier_session_write() {
    let fixture = Fixture::new().await;
    for sql in [
        "CREATE FUNCTION fail_last_batch_session() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF NEW.video_id = 'batch-128' THEN
                 RAISE EXCEPTION 'injected session failure';
             END IF;
             RETURN NEW;
         END $$",
        "CREATE TRIGGER fail_last_batch_session BEFORE INSERT ON youtube_live_sessions
         FOR EACH ROW EXECUTE FUNCTION fail_last_batch_session()",
    ] {
        fixture.execute(sql, &[]).await;
    }
    assert!(!persist_wide(&fixture).await);
    assert_eq!(fixture.count("youtube_live_sessions").await, 0);
    assert_eq!(fixture.count("youtube_live_reconciliation_heads").await, 0);
    fixture
        .execute(
            "DROP TRIGGER fail_last_batch_session ON youtube_live_sessions",
            &[],
        )
        .await;
    assert!(persist_wide(&fixture).await);
    let written = i64::try_from(SESSIONS).expect("sessions");
    assert_eq!(fixture.count("youtube_live_sessions").await, written);
    assert_eq!(
        fixture.count("youtube_live_reconciliation_heads").await,
        written
    );
}

#[tokio::test]
async fn repeated_observation_is_a_heap_only_update() {
    let fixture = Fixture::new().await;
    let session = observed("hot-update-01");
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    write_session(&lease, &BTreeMap::new(), &session)
        .await
        .expect("insert session");
    let tx = lease.transaction().await.expect("tx");
    let mut stored = SessionState {
        present: true,
        ..session
    };
    for minute in 1..=5 {
        let seen = stored.last_seen_at + Duration::from_secs(60);
        let next = SessionState {
            last_seen_at: seen,
            status_observed_at: Some(seen),
            ..stored.clone()
        };
        let prior = BTreeMap::from([(stored.video_id.clone(), stored.clone())]);
        write_session(&tx, &prior, &next)
            .await
            .unwrap_or_else(|error| panic!("refresh {minute}: {error}"));
        stored = next;
    }
    let row = tx
        .query_one(
            &Statement::asset(
                "SELECT pg_stat_get_xact_tuples_updated('public.youtube_live_sessions'::regclass),
                        pg_stat_get_xact_tuples_hot_updated('public.youtube_live_sessions'::regclass)",
            ),
            &[],
        )
        .await
        .expect("tuple stats");
    let counts: (i64, i64) = (row.get(0), row.get(1));
    assert_eq!(
        counts,
        (5, 5),
        "repeated observations must not rewrite live session indexes"
    );
    tx.rollback().await.expect("rollback");
}
