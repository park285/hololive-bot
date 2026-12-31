use std::assert_matches;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Lease, Querier, SqlState, Statement};
use hololive_youtube_canonical::model::{LiveStatus, system_time};
use hololive_youtube_reconcile::live::{EndEvidenceKind, SessionState};

use super::super::consumer::live::headless;
use super::super::consumer::live::persist::upsert_head;
use super::super::error::Error;
use super::support::{Fixture, at};

const MINUTE: Duration = Duration::from_secs(60);
const TOAST_LENGTH: u32 = 17_000;

pub fn toast_history(start: SystemTime) -> Vec<SystemTime> {
    (0..TOAST_LENGTH)
        .map(|minute| start + MINUTE * minute)
        .collect()
}

fn start() -> SystemTime {
    system_time(at("2026-10-06T00:00:00Z"))
}

async fn write(lease: &Lease, state: &SessionState) -> u64 {
    upsert_head(lease, state).await.expect("upsert live head")
}

fn upcoming(video_id: &str, history: Option<Vec<SystemTime>>) -> SessionState {
    let mut state = headless(video_id, LiveStatus::Upcoming);
    state.ignored_absences = history;
    state
}

pub async fn toast_ids(fixture: &Fixture) -> Vec<i64> {
    let admin = fixture.admin().await;
    let row = admin
        .query_one(
            &Statement::asset(
                "SELECT namespace.nspname, toast.relname
                 FROM pg_class head JOIN pg_class toast ON toast.oid = head.reltoastrelid
                 JOIN pg_namespace namespace ON namespace.oid = toast.relnamespace
                 WHERE head.oid = 'youtube_live_reconciliation_heads'::regclass",
            ),
            &[],
        )
        .await
        .expect("toast relation");
    let (schema, table): (String, String) = (row.get(0), row.get(1));
    let sql: &'static str = format!(
        "SELECT array_agg(DISTINCT chunk_id::bigint ORDER BY chunk_id::bigint) FROM \"{schema}\".\"{table}\""
    )
    .leak();
    let ids: Option<Vec<i64>> = admin
        .query_one(&Statement::asset(sql), &[])
        .await
        .expect("toast chunks")
        .get(0);
    ids.unwrap_or_default()
}

pub async fn stored_ignored(fixture: &Fixture, video_id: &str, want: &[SystemTime]) -> bool {
    fixture
        .scalar(
            "SELECT ignored_absence_scheduled_for = $2::timestamptz[]
             FROM youtube_live_reconciliation_heads WHERE video_id = $1",
            &[&video_id, &want],
        )
        .await
}

const NONE: [i64; 0] = [];

#[tokio::test]
async fn unchanged_toast_array_keeps_its_storage() {
    let fixture = Fixture::new().await;
    let lease = fixture.runtime.acquire().await.expect("runtime lease");
    let at = start();
    let history = toast_history(at);
    let mut state = upcoming("head-toast", Some(history.clone()));
    assert_eq!(write(&lease, &state).await, 1);
    let before = toast_ids(&fixture).await;
    assert_ne!(before, NONE);
    state.clock.last_upcoming_positive_at = Some(at);
    assert_eq!(write(&lease, &state).await, 1);
    assert_eq!(toast_ids(&fixture).await, before);
    let stored: SystemTime = fixture
        .scalar(
            "SELECT last_upcoming_positive_at FROM youtube_live_reconciliation_heads WHERE video_id = 'head-toast'",
            &[],
        )
        .await;
    assert_eq!(stored, at);
    assert_eq!(write(&lease, &state).await, 0);
    let mut appended = history;
    appended.push(at + MINUTE * TOAST_LENGTH);
    state.ignored_absences = Some(appended.clone());
    assert_eq!(write(&lease, &state).await, 1);
    assert_ne!(toast_ids(&fixture).await, before);
    assert!(stored_ignored(&fixture, "head-toast", &appended).await);
    state.ignored_absences = Some(Vec::new());
    assert_eq!(write(&lease, &state).await, 1);
    assert!(stored_ignored(&fixture, "head-toast", &[]).await);
}

#[tokio::test]
async fn omitted_history_keeps_the_stored_array() {
    let fixture = Fixture::new().await;
    let lease = fixture.runtime.acquire().await.expect("runtime lease");
    let at = start();
    let history = toast_history(at);
    let mut state = upcoming("head-omit", Some(history.clone()));
    assert_eq!(write(&lease, &state).await, 1);
    let before = toast_ids(&fixture).await;
    assert_ne!(before, NONE);
    state.ignored_absences = None;
    assert_eq!(write(&lease, &state).await, 0);
    state.clock.last_end_evidence_at = Some(at);
    assert_eq!(write(&lease, &state).await, 1);
    assert_eq!(toast_ids(&fixture).await, before);
    assert!(stored_ignored(&fixture, "head-omit", &history).await);
    let fresh = upcoming("head-fresh", None);
    assert_eq!(write(&lease, &fresh).await, 1);
    assert!(stored_ignored(&fixture, "head-fresh", &[]).await);
}

#[tokio::test]
async fn ended_head_clears_loaded_and_omitted_history() {
    let fixture = Fixture::new().await;
    let lease = fixture.runtime.acquire().await.expect("runtime lease");
    let history = toast_history(start());
    for omitted in [true, false] {
        let mut state = upcoming("head-ended", Some(history.clone()));
        assert_eq!(write(&lease, &state).await, 1);
        state.status = LiveStatus::Ended;
        if omitted {
            state.ignored_absences = None;
        }
        assert_eq!(write(&lease, &state).await, 1);
        assert!(stored_ignored(&fixture, "head-ended", &[]).await);
        assert_eq!(write(&lease, &state).await, 0, "omitted {omitted}");
    }
    let mut fresh = upcoming("head-ended-fresh", Some(history));
    fresh.status = LiveStatus::Ended;
    assert_eq!(write(&lease, &fresh).await, 1);
    assert!(stored_ignored(&fixture, "head-ended-fresh", &[]).await);
}

#[tokio::test]
async fn a_partial_end_candidate_is_rejected() {
    let fixture = Fixture::new().await;
    let lease = fixture.runtime.acquire().await.expect("runtime lease");
    let mut state = upcoming("head-partial", Some(Vec::new()));
    state.clock.end_candidate_kind = Some(EndEvidenceKind::ExplicitEnd);
    state.clock.end_candidate_observation_id = Some(900);
    let error = upsert_head(&lease, &state)
        .await
        .expect_err("end candidate without a recheck time");
    assert_matches!(
        &error,
        Error::Query { source, .. } if source.code() == Some(&SqlState::CHECK_VIOLATION),
        "{error:?}",
    );
}
