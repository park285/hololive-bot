use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_db::postgres::{Lease, Querier, Statement, Tx};
use hololive_model::contracts::sourceobservation::Provider;
use hololive_youtube_canonical::model::{LiveStatus, system_time};
use hololive_youtube_reconcile::live::{LifecycleOrigin, SessionState};
use hololive_youtube_reconcile::schedule::{Decision, Evidence, Item, Session, reduce};

use super::super::consumer::live::write_session;
use super::super::consumer::schedule::{Stored, load, persist};
use super::super::{Error, Observation};
use super::live_evidence::wait_blocked_by;
use super::schedule::{item as schedule_item, schedule};
use super::support::{CHANNEL, Fixture, at, proof};

const HOUR: Duration = Duration::from_hours(1);

fn observation(effective_at: SystemTime) -> Observation {
    Observation {
        id: 1,
        envelope: schedule(
            &proof("official_schedule", "global:hololive-schedule", 1),
            schedule_item("x"),
        ),
        received_at: effective_at,
        attempt_count: 0,
        lease_owner: String::new(),
        lease_token: String::new(),
        lease_expires_at: UNIX_EPOCH,
        effective_at,
        source_event_fallback: false,
    }
}

fn observed() -> SystemTime {
    system_time(at("2026-10-05T01:00:00Z"))
}

fn batch_item(index: usize) -> Item {
    let video_id = format!("schedule-batch-{index:04}");
    Item {
        group_key: "schedule-batch".to_owned(),
        provider: Provider::HololiveOfficial,
        external_id: video_id.clone(),
        video_id,
        channel_id: CHANNEL.to_owned(),
        title: format!("Title {index}"),
        scheduled_at: observed() + HOUR,
        ended_at: None,
        is_live: false,
        collabo_talent_names: Vec::new(),
    }
}

fn batch_session(item: &Item) -> Session {
    Session {
        video_id: item.video_id.clone(),
        channel_id: CHANNEL.to_owned(),
        status: LiveStatus::Upcoming,
        title: item.title.clone(),
        scheduled_start_time: Some(item.scheduled_at),
        last_seen_at: observed() + Duration::from_secs(1),
        schedule_observed_at: Some(observed()),
        title_observed_at: Some(observed()),
    }
}

fn batch(count: usize) -> Decision {
    let items: Vec<Item> = (0..count).map(batch_item).collect();
    Decision {
        sessions: items.iter().map(batch_session).collect(),
        items,
        applications: Vec::new(),
    }
}

async fn persist_committed(fixture: &Fixture, decision: &Decision) -> Result<(), Error> {
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    let tx = lease.transaction().await.expect("tx");
    let result = persist(&tx, &observation(observed()), &Stored::new(), decision).await;
    if result.is_ok() {
        tx.commit().await.expect("commit");
    } else {
        tx.rollback().await.expect("rollback");
    }
    result
}

#[tokio::test]
async fn batch_persists_items_before_sessions_and_keeps_the_first_duplicate() {
    let fixture = Fixture::new().await;
    for sql in [
        "CREATE FUNCTION assert_schedule_items_ready() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF (SELECT count(*) FROM youtube_schedule_items) <> 129 THEN
                 RAISE EXCEPTION 'schedule sessions preceded items';
             END IF;
             RETURN NEW;
         END $$",
        "CREATE TRIGGER schedule_items_ready BEFORE INSERT ON youtube_live_sessions
         FOR EACH ROW EXECUTE FUNCTION assert_schedule_items_ready()",
    ] {
        fixture.execute(sql, &[]).await;
    }
    let mut decision = batch(129);
    let duplicate = Item {
        title: "must not replace first".to_owned(),
        ..decision.items[0].clone()
    };
    decision.items.push(duplicate);
    decision.sessions.push(Session {
        channel_id: String::new(),
        video_id: "no-channel".to_owned(),
        ..decision.sessions[0].clone()
    });
    persist_committed(&fixture, &decision)
        .await
        .expect("persist batch");
    let counts = (
        fixture.count("youtube_schedule_items").await,
        fixture.count("youtube_live_sessions").await,
        fixture.count("youtube_live_reconciliation_heads").await,
    );
    assert_eq!(counts, (129, 129, 0));
    let joined: String = fixture
        .scalar(
            "SELECT concat_ws('|', item.title, session.title, item.collabo_talent_names IS NOT NULL,
                    cardinality(item.collabo_talent_names), item.observed_at = $2, session.title_observed_at = $2,
                    session.last_seen_at = $3, session.lifecycle_origin)
             FROM youtube_schedule_items AS item JOIN youtube_live_sessions AS session USING (video_id)
             WHERE item.external_id = $1",
            &[&decision.items[0].external_id, &observed(), &decision.sessions[0].last_seen_at],
        )
        .await;
    assert_eq!(joined, "Title 0|Title 0|t|0|t|t|t|metadata_only");
}

#[tokio::test]
async fn batch_failure_rolls_back_all_items_and_sessions() {
    for target in ["youtube_schedule_items", "youtube_live_sessions"] {
        let fixture = Fixture::new().await;
        fixture
            .execute(
                "CREATE FUNCTION fail_schedule_batch() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN
                     IF NEW.video_id = 'schedule-batch-0259' THEN
                         RAISE EXCEPTION 'schedule batch rejected' USING ERRCODE = '23514';
                     END IF;
                     RETURN NEW;
                 END $$",
                &[],
            )
            .await;
        let create = if target == "youtube_schedule_items" {
            "CREATE TRIGGER reject_schedule_batch BEFORE INSERT OR UPDATE ON youtube_schedule_items
             FOR EACH ROW EXECUTE FUNCTION fail_schedule_batch()"
        } else {
            "CREATE TRIGGER reject_schedule_batch BEFORE INSERT OR UPDATE ON youtube_live_sessions
             FOR EACH ROW EXECUTE FUNCTION fail_schedule_batch()"
        };
        fixture.execute(create, &[]).await;
        let decision = batch(260);
        let error = persist_committed(&fixture, &decision)
            .await
            .expect_err("rejected batch");
        let rolled_back = (
            format!("{error:?}").contains("schedule batch rejected"),
            fixture.count("youtube_schedule_items").await,
            fixture.count("youtube_live_sessions").await,
        );
        assert_eq!(rolled_back, (true, 0, 0), "{target}");
        fixture
            .execute("DROP FUNCTION fail_schedule_batch() CASCADE", &[])
            .await;
        persist_committed(&fixture, &decision)
            .await
            .expect("retry batch");
        let written = (
            fixture.count("youtube_schedule_items").await,
            fixture.count("youtube_live_sessions").await,
        );
        assert_eq!(written, (260, 260), "{target}");
    }
}

fn video_item(video_id: &str) -> Item {
    Item {
        video_id: video_id.to_owned(),
        external_id: video_id.to_owned(),
        ..batch_item(0)
    }
}

#[tokio::test]
async fn state_does_not_wait_for_an_unused_head() {
    let fixture = Fixture::new().await;
    for sql in [
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, lifecycle_origin)
         VALUES ('schedule-existing', 'channel', 'LIVE', NULL, 'observed')",
        "INSERT INTO youtube_live_reconciliation_heads (video_id, status) VALUES ('schedule-existing', 'UPCOMING')",
    ] {
        fixture.execute(sql, &[]).await;
    }
    let mut blocker = fixture.admin().await;
    let held = blocker.transaction().await.expect("blocker tx");
    held.execute(
        &Statement::asset("SELECT video_id FROM youtube_live_reconciliation_heads FOR UPDATE"),
        &[],
    )
    .await
    .expect("lock heads");
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    let tx = lease.transaction().await.expect("tx");
    tx.execute(&Statement::asset("SET LOCAL lock_timeout = '100ms'"), &[])
        .await
        .expect("lock timeout");
    let (state, _) = load(&tx, &[video_item("schedule-existing")])
        .await
        .expect("load schedule state");
    let session = &state.sessions["schedule-existing"];
    assert_eq!(
        (session.status, session.title.as_str()),
        (LiveStatus::Live, "")
    );
    tx.rollback().await.expect("rollback");
    held.rollback().await.expect("release heads");
}

#[tokio::test]
async fn state_retains_status_from_head_without_session() {
    let fixture = Fixture::new().await;
    fixture
        .execute(
            "INSERT INTO youtube_live_reconciliation_heads (video_id, status)
             VALUES ('head-upcoming', 'UPCOMING'), ('head-live', 'LIVE'), ('head-ended', 'ENDED')",
            &[],
        )
        .await;
    let mut items: Vec<Item> = ["head-upcoming", "head-live", "head-ended", "missing"]
        .into_iter()
        .map(video_item)
        .collect();
    items.push(Item {
        video_id: String::new(),
        channel_id: String::new(),
        external_id: "temporary".to_owned(),
        ..batch_item(0)
    });
    let lease = fixture.runtime.acquire().await.expect("runtime lease");
    let (state, _) = load(&lease, &items).await.expect("load schedule state");
    let statuses: BTreeMap<&str, LiveStatus> = state
        .sessions
        .iter()
        .map(|(id, session)| (id.as_str(), session.status))
        .collect();
    let want = BTreeMap::from([
        ("head-ended", LiveStatus::Ended),
        ("head-live", LiveStatus::Live),
        ("head-upcoming", LiveStatus::Upcoming),
    ]);
    assert_eq!(statuses, want);
    let evidence = Evidence {
        observation_id: 1,
        provider: Provider::HololiveOfficial,
        group_key: "test".to_owned(),
        items,
        effective_at: observed(),
        received_at: observed(),
    };
    let decision = reduce(state, evidence).expect("reduce head-only schedule");
    let ids: Vec<&str> = decision
        .sessions
        .iter()
        .map(|session| session.video_id.as_str())
        .collect();
    assert_eq!(ids, ["head-upcoming", "head-live", "missing"]);
}

#[tokio::test]
async fn loaded_session_stays_locked_until_persistence() {
    let fixture = Fixture::new().await;
    let decision = batch(1);
    persist_committed(&fixture, &decision)
        .await
        .expect("seed session");
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    let tx = lease.transaction().await.expect("tx");
    let (state, stored) = load(&tx, &decision.items)
        .await
        .expect("load schedule state");
    let unlocked: i64 = fixture
        .scalar(
            "SELECT count(*) FROM (SELECT video_id FROM youtube_live_sessions FOR UPDATE SKIP LOCKED) AS available",
            &[],
        )
        .await;
    assert_eq!((state.sessions.len(), unlocked), (1, 0));
    persist(&tx, &observation(observed()), &stored, &decision)
        .await
        .expect("persist under lock");
    tx.commit().await.expect("commit");
}

fn concurrent_live(video_id: &str, status: LiveStatus, newer: SystemTime) -> SessionState {
    let mut session = SessionState::new(video_id, status, newer);
    session.channel_id = CHANNEL.to_owned();
    session.title = "new live title".to_owned();
    session.title_observed_at = Some(newer);
    session.schedule_observed_at = Some(newer);
    session.scheduled_start_time = Some(newer);
    session.is_premiere = Some(true);
    session.lifecycle_origin = LifecycleOrigin::Observed;
    session.status_observed_at = Some(newer);
    session.present = false;
    session
}

async fn reduced_batch(schedule_tx: &Tx<'_>) -> (Decision, Stored) {
    let items = batch(1).items;
    let (state, stored) = load(schedule_tx, &items).await.expect("load");
    assert!(state.sessions.is_empty());
    let evidence = Evidence {
        observation_id: 1,
        provider: Provider::HololiveOfficial,
        group_key: "schedule-batch".to_owned(),
        items,
        effective_at: observed(),
        received_at: observed(),
    };
    (reduce(state, evidence).expect("reduce"), stored)
}

async fn concurrent_conflict(status: LiveStatus) -> (Fixture, SessionState, Option<String>) {
    let fixture = Fixture::new().await;
    let mut schedule_lease = fixture.runtime.acquire().await.expect("schedule lease");
    let schedule_tx = schedule_lease.transaction().await.expect("schedule tx");
    let (session, conflict) = Box::pin(race_live_insert(&fixture, &schedule_tx, status)).await;
    schedule_tx.rollback().await.expect("rollback schedule");
    (fixture, session, conflict)
}

async fn race_live_insert(
    fixture: &Fixture,
    schedule_tx: &Tx<'_>,
    status: LiveStatus,
) -> (SessionState, Option<String>) {
    let (decision, stored) = reduced_batch(schedule_tx).await;
    let newer = observed() + Duration::from_secs(60);
    let session = concurrent_live(&decision.items[0].video_id, status, newer);
    let mut live_lease = fixture.runtime.acquire().await.expect("live lease");
    let (live_tx, live_pid) = uncommitted_insert(&mut live_lease, &session).await;
    let observation = observation(observed());
    let release = commit_when_waited_on(fixture, live_tx, live_pid);
    let result = Box::pin(persist_racing(
        schedule_tx,
        (&observation, &stored, &decision),
        release,
    ))
    .await;
    (session, conflicting_video(result))
}

async fn persist_racing(
    tx: &Tx<'_>,
    (observation, stored, decision): (&Observation, &Stored, &Decision),
    release: impl Future<Output = ()>,
) -> Result<(), Error> {
    let (result, ()) = tokio::join!(persist(tx, observation, stored, decision), release);
    result
}

async fn commit_when_waited_on(fixture: &Fixture, tx: Tx<'_>, pid: i32) {
    wait_blocked_by(fixture, pid).await;
    tx.commit().await.expect("commit live");
}

fn conflicting_video(result: Result<(), Error>) -> Option<String> {
    match result {
        Err(Error::LiveSessionConflict { video_id, .. }) => Some(video_id),
        _ => None,
    }
}

async fn uncommitted_insert<'a>(lease: &'a mut Lease, session: &SessionState) -> (Tx<'a>, i32) {
    let tx = lease.transaction().await.expect("live tx");
    write_session(&tx, &BTreeMap::new(), session)
        .await
        .expect("concurrent insert");
    let pid: i32 = tx
        .query_one(&Statement::asset("SELECT pg_backend_pid()"), &[])
        .await
        .expect("pid")
        .get(0);
    (tx, pid)
}

#[tokio::test]
async fn schedule_reports_conflict_with_concurrent_live_insertion() {
    for status in [LiveStatus::Live, LiveStatus::Ended] {
        let (fixture, session, conflict) = Box::pin(concurrent_conflict(status)).await;
        let stored: String = fixture
            .scalar(
                "SELECT concat_ws('|', status, title, lifecycle_origin, is_premiere,
                        last_seen_at = $2, title_observed_at = $2, scheduled_start_time = $2)
                 FROM youtube_live_sessions WHERE video_id = $1",
                &[&session.video_id, &session.last_seen_at],
            )
            .await;
        let outcome = (
            conflict,
            stored,
            fixture.count("youtube_schedule_items").await,
        );
        let want = (
            Some(session.video_id.clone()),
            format!("{}|new live title|observed|t|t|t|t", status.label()),
            0,
        );
        assert_eq!(outcome, want);
    }
}

#[tokio::test]
async fn unknown_and_equal_observation_clocks_keep_the_first_equal_write() {
    let fixture = Fixture::new().await;
    let observed_at = system_time(at("2026-09-29T12:00:00Z"));
    fixture
        .execute(
            "INSERT INTO youtube_schedule_items (group_key, provider, external_id, title, scheduled_at, collabo_talent_names)
             VALUES ('legacy-group', 'hololive_official', 'legacy-item', 'Legacy', $1, ARRAY['Legacy guest'])",
            &[&observed_at],
        )
        .await;
    let mut item = Item {
        group_key: "legacy-group".to_owned(),
        external_id: "legacy-item".to_owned(),
        video_id: String::new(),
        channel_id: String::new(),
        title: "Current".to_owned(),
        scheduled_at: observed_at + HOUR,
        collabo_talent_names: vec!["Current guest".to_owned()],
        ..batch_item(0)
    };
    let observation = observation(observed_at);
    for _ in 0..2 {
        let lease = fixture.runtime.acquire().await.expect("runtime lease");
        let decision = Decision {
            items: vec![item.clone()],
            ..Decision::default()
        };
        persist(&lease, &observation, &Stored::new(), &decision)
            .await
            .expect("persist item");
        item.title = "Equal-time conflict".to_owned();
        item.collabo_talent_names = vec!["Conflicting guest".to_owned()];
    }
    let stored: String = fixture
        .scalar(
            "SELECT concat_ws('|', title, array_to_string(collabo_talent_names, ','), observed_at = $1)
             FROM youtube_schedule_items WHERE external_id = 'legacy-item'",
            &[&observed_at],
        )
        .await;
    assert_eq!(stored, "Current|Current guest|t");
}
