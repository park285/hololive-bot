use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_youtube_canonical::model::LiveStatus;
use hololive_youtube_reconcile::live::{
    Decision, EndEvidenceKind, LifecycleOrigin, PendingEnd, SessionState,
};

use super::super::consumer::live::persist::upsert_head;
use super::super::consumer::live::state::load_sessions;
use super::super::consumer::live::{persist_decision, upsert_confirmed_premiere, write_session};
use super::support::Fixture;

const PROBE: [&str; 6] = [
    "CREATE TABLE write_probe (seq bigint NOT NULL, target text NOT NULL, video_id text NOT NULL)",
    "CREATE SEQUENCE write_probe_seq",
    "CREATE TABLE write_probe_fail (target text NOT NULL, video_id text NOT NULL)",
    "CREATE FUNCTION probe_write() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER AS $$
     BEGIN
         INSERT INTO write_probe VALUES (nextval('write_probe_seq'), TG_TABLE_NAME, NEW.video_id);
         IF EXISTS (SELECT 1 FROM write_probe_fail WHERE target = TG_TABLE_NAME AND video_id = NEW.video_id) THEN
             RAISE EXCEPTION 'injected write failure';
         END IF;
         RETURN NEW;
     END $$",
    "CREATE TRIGGER probe_session BEFORE INSERT OR UPDATE ON youtube_live_sessions
     FOR EACH ROW EXECUTE FUNCTION probe_write()",
    "CREATE TRIGGER probe_head BEFORE INSERT OR UPDATE ON youtube_live_reconciliation_heads
     FOR EACH ROW EXECUTE FUNCTION probe_write()",
];
const PROBE_PENDING: &str =
    "CREATE TRIGGER probe_pending BEFORE INSERT OR UPDATE ON youtube_live_pending_ends
     FOR EACH ROW EXECUTE FUNCTION probe_write()";
const SESSIONS: &str = "youtube_live_sessions";
const HEADS: &str = "youtube_live_reconciliation_heads";
const PENDING: &str = "youtube_live_pending_ends";

fn seen() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_786_000_000)
}

fn observed(video_id: &str) -> SessionState {
    let mut session = SessionState::new(video_id, LiveStatus::Live, seen());
    session.channel_id = "channel".to_owned();
    session.lifecycle_origin = LifecycleOrigin::Observed;
    session.present = false;
    session
}

async fn probed(pending: bool) -> Fixture {
    let fixture = Fixture::new().await;
    for sql in PROBE {
        fixture.execute(sql, &[]).await;
    }
    if pending {
        fixture.execute(PROBE_PENDING, &[]).await;
    }
    fixture
}

async fn persist(fixture: &Fixture, mut decision: Decision) -> bool {
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    let tx = lease.transaction().await.expect("tx");
    let persisted = persist_decision(&tx, &BTreeMap::new(), &mut decision)
        .await
        .is_ok();
    if persisted {
        tx.commit().await.expect("commit");
    } else {
        tx.rollback().await.expect("rollback");
    }
    persisted
}

async fn writes(fixture: &Fixture) -> Vec<String> {
    fixture
        .strings(
            "SELECT target || ':' || video_id FROM write_probe ORDER BY seq",
            &[],
        )
        .await
}

async fn executed(fixture: &Fixture) -> i64 {
    fixture
        .scalar(
            "SELECT CASE WHEN is_called THEN last_value ELSE 0 END FROM write_probe_seq",
            &[],
        )
        .await
}

fn decision(sessions: Vec<SessionState>, pending_ends: Vec<PendingEnd>) -> Decision {
    Decision {
        sessions,
        pending_ends,
        absence_slot: None,
        applications: Vec::new(),
    }
}

fn labelled(target: &str, id: &str) -> String {
    format!("{target}:{id}")
}

#[tokio::test]
async fn decision_writes_each_session_before_its_head_and_skips_headless_session_rows() {
    let fixture = probed(false).await;
    let mut head_only = SessionState::new("b", LiveStatus::Live, seen());
    head_only.head_present = true;
    assert!(
        persist(
            &fixture,
            decision(vec![observed("a"), head_only, observed("c")], Vec::new())
        )
        .await
    );
    let want = [
        (SESSIONS, "a"),
        (HEADS, "a"),
        (HEADS, "b"),
        (SESSIONS, "c"),
        (HEADS, "c"),
    ]
    .map(|(target, id)| labelled(target, id));
    assert_eq!(writes(&fixture).await, want);
}

fn wide_sessions() -> Vec<SessionState> {
    (0..130)
        .map(|index| observed(&format!("video-{index:03}")))
        .collect()
}

#[tokio::test]
async fn wide_session_decision_keeps_order_and_stops_after_failure() {
    let fixture = probed(false).await;
    assert!(persist(&fixture, decision(wide_sessions(), Vec::new())).await);
    let want: Vec<String> = (0..130)
        .flat_map(|index| {
            let id = format!("video-{index:03}");
            [labelled(SESSIONS, &id), labelled(HEADS, &id)]
        })
        .collect();
    assert_eq!(writes(&fixture).await, want);
    let failing = probed(false).await;
    failing
        .execute("INSERT INTO write_probe_fail VALUES ('youtube_live_reconciliation_heads', 'video-064')", &[])
        .await;
    assert!(!persist(&failing, decision(wide_sessions(), Vec::new())).await);
    assert_eq!(
        executed(&failing).await,
        130,
        "no statement may run after the failing one"
    );
}

fn pending(index: usize) -> PendingEnd {
    PendingEnd {
        kind: EndEvidenceKind::ExplicitEnd,
        video_id: format!("video-{index:03}"),
        channel_id: "channel".to_owned(),
        observation_id: 9_000_001,
        effective_at: seen(),
        received_at: seen(),
        scheduled_for: seen(),
        ended_at: None,
        negative_eligible: true,
        scope_covers: true,
    }
}

#[tokio::test]
async fn pending_end_writes_keep_order_and_stop_after_failure() {
    let fixture = probed(true).await;
    assert!(
        persist(
            &fixture,
            decision(Vec::new(), (0..260).map(pending).collect())
        )
        .await
    );
    let want: Vec<String> = (0..260)
        .map(|index| labelled(PENDING, &format!("video-{index:03}")))
        .collect();
    assert_eq!(writes(&fixture).await, want);
    let failing = probed(true).await;
    failing
        .execute(
            "INSERT INTO write_probe_fail VALUES ('youtube_live_pending_ends', 'video-130')",
            &[],
        )
        .await;
    assert!(
        !persist(
            &failing,
            decision(Vec::new(), (0..260).map(pending).collect())
        )
        .await
    );
    assert_eq!(
        executed(&failing).await,
        131,
        "no statement may run after the failing one"
    );
}

const UPSERT_PENDING: Statement = Statement::asset(include_str!(
    "../queries/repository_live_pending_end_upsert.sql"
));

#[tokio::test]
async fn pending_upsert_skips_identical_evidence() {
    let fixture = Fixture::new().await;
    let lease = fixture.runtime.acquire().await.expect("runtime lease");
    let now = seen();
    let mut affected = Vec::new();
    for ended_at in [None, None, Some(now)] {
        let rows = lease
            .execute(
                &UPSERT_PENDING,
                &[
                    &"hotpath-pending",
                    &"hotpath-channel",
                    &"EXPLICIT_END",
                    &9_000_001_i64,
                    &now,
                    &now,
                    &now,
                    &ended_at,
                    &true,
                    &true,
                ],
            )
            .await
            .expect("pending upsert");
        affected.push(rows);
    }
    assert_eq!(affected, [1, 0, 1]);
}

async fn head_writes(fixture: &Fixture, session: &SessionState) -> u64 {
    let lease = fixture.runtime.acquire().await.expect("runtime lease");
    upsert_head(&lease, session).await.expect("upsert head")
}

async fn review_snapshot(fixture: &Fixture) -> (String, String) {
    let row = fixture
        .admin()
        .await
        .query_one(
            &Statement::asset(
                "SELECT head.ctid::text, review.snapshot_sha256::text
                 FROM youtube_live_reconciliation_heads AS head
                 CROSS JOIN LATERAL youtube_live_review_snapshot(head.video_id) AS review
                 WHERE head.video_id = 'head-noop'",
            ),
            &[],
        )
        .await
        .expect("review snapshot");
    (row.get(0), row.get(1))
}

async fn noop_head(fixture: &Fixture) -> SessionState {
    let mut session = SessionState::new("head-noop", LiveStatus::Upcoming, seen());
    session.channel_id = "head-noop-channel".to_owned();
    session.lifecycle_origin = LifecycleOrigin::Observed;
    session.present = false;
    session.clock.last_upcoming_positive_at = Some(seen());
    session.clock.last_upcoming_positive_seen_at = Some(seen());
    let lease = fixture.runtime.acquire().await.expect("runtime lease");
    write_session(&lease, &BTreeMap::new(), &session)
        .await
        .expect("insert session");
    session
}

#[tokio::test]
async fn identical_head_keeps_review_snapshot_and_new_evidence_invalidates_it() {
    let fixture = Fixture::new().await;
    let mut session = noop_head(&fixture).await;
    let first = (
        head_writes(&fixture, &session).await,
        review_snapshot(&fixture).await,
    );
    let repeat = (
        head_writes(&fixture, &session).await,
        review_snapshot(&fixture).await,
    );
    assert_eq!(
        (first.0, repeat.0, &first.1),
        (1, 0, &repeat.1),
        "identical evidence rewrote the head"
    );
    session.clock.last_upcoming_positive_seen_at = Some(seen() + Duration::from_secs(1));
    let changed = (
        head_writes(&fixture, &session).await,
        review_snapshot(&fixture).await,
    );
    assert_eq!(changed.0, 1);
    assert!(
        changed.1.0 != repeat.1.0 && changed.1.1 != repeat.1.1,
        "new clock must persist and invalidate review"
    );
    session.ignored_absences = Some(vec![seen() - Duration::from_secs(60)]);
    let ignored = (
        head_writes(&fixture, &session).await,
        head_writes(&fixture, &session).await,
    );
    let ignored_snapshot = review_snapshot(&fixture).await;
    assert_eq!(ignored, (1, 0));
    assert_ne!(
        ignored_snapshot.1, changed.1.1,
        "replay evidence must invalidate review"
    );
    session.ignored_absences = None;
    assert_eq!(
        (
            head_writes(&fixture, &session).await,
            review_snapshot(&fixture).await
        ),
        (0, ignored_snapshot),
        "omitted history must not rewrite the head"
    );
}

#[tokio::test]
async fn cleared_ignored_history_writes_once_and_omission_stays_quiet() {
    let fixture = Fixture::new().await;
    let mut session = noop_head(&fixture).await;
    session.ignored_absences = Some(vec![seen() - Duration::from_secs(60)]);
    head_writes(&fixture, &session).await;
    let mut affected = Vec::new();
    for history in [Some(Vec::new()), Some(Vec::new()), None] {
        session.ignored_absences = history;
        affected.push(head_writes(&fixture, &session).await);
    }
    assert_eq!(affected, [1, 0, 0]);
}

async fn persist_locked(fixture: &Fixture, next: &SessionState) {
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    let tx = lease.transaction().await.expect("tx");
    let state = load_sessions(&tx, &[], std::slice::from_ref(&next.video_id))
        .await
        .expect("load locked session");
    write_session(&tx, &state.sessions, next)
        .await
        .expect("write session");
    tx.commit().await.expect("commit");
}

async fn session_xmin(fixture: &Fixture) -> String {
    fixture
        .scalar(
            "SELECT xmin::text FROM youtube_live_sessions WHERE video_id = 'hotpath-noop'",
            &[],
        )
        .await
}

fn hotpath_session() -> SessionState {
    let now = seen();
    let mut session = SessionState::new("hotpath-noop", LiveStatus::Live, now);
    session.channel_id = "hotpath-channel".to_owned();
    session.title = "title".to_owned();
    session.scheduled_start_time = Some(now - Duration::from_hours(1));
    session.started_at = Some(now);
    session.live_first_seen_at = Some(now);
    session.lifecycle_origin = LifecycleOrigin::MetadataOnly;
    session.present = false;
    session
}

#[tokio::test]
async fn session_write_follows_the_locked_row() {
    let fixture = Fixture::new().await;
    let mut session = hotpath_session();
    persist_locked(&fixture, &session).await;
    let inserted = session_xmin(&fixture).await;
    persist_locked(&fixture, &session).await;
    assert_eq!(
        session_xmin(&fixture).await,
        inserted,
        "unchanged session must not be rewritten"
    );
    session.scheduled_start_time = None;
    session.last_seen_at = seen() - Duration::from_hours(1);
    persist_locked(&fixture, &session).await;
    assert_ne!(
        session_xmin(&fixture).await,
        inserted,
        "changed session must be written"
    );
    let stored: (Option<SystemTime>, SystemTime) = (
        fixture
            .scalar("SELECT scheduled_start_time FROM youtube_live_sessions WHERE video_id = 'hotpath-noop'", &[])
            .await,
        fixture
            .scalar("SELECT last_seen_at FROM youtube_live_sessions WHERE video_id = 'hotpath-noop'", &[])
            .await,
    );
    assert_eq!(stored, (None, session.last_seen_at));
}

#[tokio::test]
async fn premiere_classification_does_not_replace_lifecycle_or_metadata() {
    let fixture = Fixture::new().await;
    let session = hotpath_session();
    persist_locked(&fixture, &session).await;
    let mut classification = session;
    classification.is_premiere = Some(true);
    classification.status = LiveStatus::Ended;
    classification.title = "classification must not replace title".to_owned();
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    let tx = lease.transaction().await.expect("tx");
    upsert_confirmed_premiere(&tx, &classification)
        .await
        .expect("classify");
    tx.commit().await.expect("commit");
    let stored: String = fixture
        .scalar(
            "SELECT concat_ws('|', status, title, is_premiere) FROM youtube_live_sessions WHERE video_id = 'hotpath-noop'",
            &[],
        )
        .await;
    assert_eq!(stored, "LIVE|title|t");
}
