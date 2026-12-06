use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime};

use hololive_shared::postgres::{Interval, Pool, Querier, Statement};

use super::super::collection::CollectionMetrics;
use super::super::roster::Roster;
use super::super::store::{Postgres, Project, Projector, Store};
use super::exposition::{exposition, sample};
use super::support::{config, database, deadline, exec};
use crate::youtube::sourceobservation::TIME_FINALIZATION_FIRST_ATTEMPT_DELAY;
use crate::youtube::targetprojection::{
    InputReader, PolicyBuilder, Refreshed, Refresher, default_policy_schedules,
};

type Videos = BTreeMap<String, Option<SystemTime>>;

async fn seed_backlog(admin: &Pool, count: u32) {
    exec(
        admin,
        &format!(
            "INSERT INTO youtube_live_sessions(video_id,channel_id,status,started_at,ended_at,status_observed_at,lifecycle_origin)
             SELECT 'backlog-'||n,'outside-roster','ENDED',now()-interval '10 days',
                    now()-interval '5 days'-n*interval '1 minute',now()-interval '5 days','observed'
             FROM generate_series(1,{count}) n;
             INSERT INTO youtube_live_time_finalizations(video_id,queue,outcome,observed_started_at,observed_ended_at,enqueued_at)
             SELECT video_id,'backlog','pending',started_at,ended_at,now()-interval '1 minute'
             FROM youtube_live_sessions WHERE channel_id='outside-roster'"
        ),
    )
    .await;
}

const fn roster(batch: i32) -> Roster {
    Roster {
        time_finalization_backlog_batch_size: batch,
    }
}

async fn finalization_videos(pool: &Pool, batch: i32) -> Videos {
    let mut lease = pool.acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("tx");
    let videos = roster(batch)
        .time_finalization_videos(&tx)
        .await
        .expect("time finalization videos");
    assert!(
        videos
            .iter()
            .all(|video| video.channel_id == "outside-roster")
    );
    videos
        .into_iter()
        .map(|video| (video.video_id, video.not_before))
        .collect()
}

async fn at(admin: &Pool, statement: &Statement, video_id: &str) -> Option<SystemTime> {
    let lease = admin.acquire().await.expect("admin");
    let row = lease
        .query_one(statement, &[&video_id])
        .await
        .expect("time query");
    Some(row.get(0))
}

const BACKLOG_WAITING: Statement = Statement::asset(
    "SELECT enqueued_at+interval '365 days' FROM youtube_live_time_finalizations WHERE video_id=$1",
);

const LAST_BACKLOG_TURN: Statement = Statement::asset(
    "SELECT GREATEST(
        (SELECT max(last_attempt_at) FROM youtube_live_time_finalizations WHERE queue='backlog'),
        (SELECT enqueued_at FROM youtube_live_time_finalizations WHERE video_id=$1)) + interval '6 seconds'",
);

const SLEEPING: Statement = Statement::asset(
    "SELECT completed_at+interval '30 days' FROM youtube_live_time_finalizations WHERE video_id=$1",
);

const FIRST_ATTEMPT: Statement = Statement::asset(
    "SELECT COALESCE(f.next_attempt_at,s.status_observed_at+$2::interval)
     FROM youtube_live_sessions s LEFT JOIN youtube_live_time_finalizations f USING(video_id)
     WHERE s.video_id=$1",
);

#[tokio::test]
async fn time_finalization_candidates_are_eligible_by_state() {
    let (db, pool) = database().await;
    exec(
        db.pool(),
        "INSERT INTO youtube_live_sessions(video_id,channel_id,status,started_at,ended_at,status_observed_at,lifecycle_origin)
        SELECT id,'outside-roster','ENDED',now()-interval '2 hours',now()-interval '1 hour',now()-interval '1 hour','observed'
        FROM unnest(ARRAY['new','positive-only','cancelled','provider','no-start','old','pending-old',
                          'finalized','exhausted','conflict','members_only','reverted']) id;
        UPDATE youtube_live_sessions SET started_at=NULL WHERE video_id IN ('positive-only','no-start');
        UPDATE youtube_live_sessions SET times_source='provider' WHERE video_id='provider';
        UPDATE youtube_live_sessions SET status_observed_at=now()-interval '49 hours'
        WHERE video_id IN ('old','pending-old');
        INSERT INTO youtube_live_reconciliation_heads(video_id,status,end_reason,last_live_positive_at)
        VALUES ('positive-only','ENDED','EXPLICIT_END',now()-interval '2 hours'),
               ('cancelled','ENDED','CANCELLED_BEFORE_LIVE',NULL);
        INSERT INTO youtube_live_time_finalizations(video_id,queue,outcome,retry_base_at,next_attempt_at)
        SELECT video_id,'new','pending',status_observed_at,now()+interval '1 hour'
        FROM youtube_live_sessions WHERE video_id='pending-old';
        INSERT INTO youtube_live_time_finalizations(video_id,queue,outcome,reason,completed_at)
        SELECT video_id,'new',video_id,CASE WHEN video_id='finalized' THEN NULL ELSE 'identity_missing' END,now()
        FROM youtube_live_sessions WHERE video_id IN ('finalized','exhausted','conflict','members_only','reverted')",
    )
    .await;
    let videos = finalization_videos(&pool, 0).await;
    let delay = Interval(TIME_FINALIZATION_FIRST_ATTEMPT_DELAY);
    let admin = db.pool().acquire().await.expect("admin");
    let mut expected = Videos::new();
    for id in ["new", "positive-only", "pending-old"] {
        let row = admin
            .query_one(&FIRST_ATTEMPT, &[&id, &delay])
            .await
            .expect("expected not_before");
        expected.insert(id.to_owned(), Some(row.get(0)));
    }
    assert_eq!(videos, expected);
}

fn builder(batch: i32) -> PolicyBuilder<Roster> {
    PolicyBuilder {
        reader: roster(batch),
        schedules: default_policy_schedules(),
    }
}

async fn refresh(refresher: &mut Refresher, builder: &PolicyBuilder<Roster>) -> Refreshed {
    refresher
        .refresh(builder, SystemTime::now(), deadline())
        .await
        .expect("refresh")
}

fn refresher(pool: &Pool) -> Refresher {
    Refresher::new(pool.clone(), Duration::from_hours(1)).expect("refresher")
}

const RETRY_ATTEMPT: Statement = Statement::asset(
    "UPDATE youtube_live_time_finalizations
     SET attempts=$1::smallint,next_attempt_at=now()+$1::smallint*interval '1 hour' WHERE video_id='new-retry'",
);

const RETRY_MEMBERSHIP: Statement = Statement::asset(
    "SELECT t.not_before=f.next_attempt_at,t.member_since_generation=$1
     FROM youtube_collection_targets t JOIN youtube_live_time_finalizations f ON f.video_id=t.subject_key
     WHERE t.projection_generation=$1 AND t.subject_key='new-retry'",
);

async fn retry_attempt(admin: &Pool, attempt: i16) {
    admin
        .acquire()
        .await
        .expect("admin")
        .execute(&RETRY_ATTEMPT, &[&attempt])
        .await
        .expect("retry attempt");
}

async fn membership(admin: &Pool, generation: i64) -> (bool, bool) {
    let row = admin
        .acquire()
        .await
        .expect("admin")
        .query_one(&RETRY_MEMBERSHIP, &[&generation])
        .await
        .expect("membership");
    (row.get(0), row.get(1))
}

#[tokio::test]
async fn new_time_finalization_retries_keep_the_projection_generation() {
    let (db, pool) = database().await;
    exec(
        db.pool(),
        "INSERT INTO youtube_live_sessions(video_id,channel_id,status,started_at,ended_at,status_observed_at,lifecycle_origin)
        VALUES ('new-retry','outside-roster','ENDED',now()-interval '2 hours',now()-interval '1 hour',now()-interval '1 hour','observed')",
    )
    .await;
    let (mut refresher, builder) = (refresher(&pool), builder(0));
    let first = refresh(&mut refresher, &builder).await;
    exec(
        db.pool(),
        "INSERT INTO youtube_live_time_finalizations(video_id,queue,outcome,attempts,retry_base_at,next_attempt_at)
        SELECT video_id,'new','pending',1,status_observed_at,now()+interval '30 minutes'
        FROM youtube_live_sessions WHERE video_id='new-retry'",
    )
    .await;
    for attempt in 1..=3 {
        retry_attempt(db.pool(), attempt).await;
        let next = refresh(&mut refresher, &builder).await;
        assert_eq!(
            (next.generation, next.sha256),
            (first.generation, first.sha256.clone())
        );
        assert_eq!(membership(db.pool(), first.generation).await, (true, true));
    }
}

async fn assert_backlog_retry_membership(
    admin: &Pool,
    pool: &Pool,
    refresher: &mut Refresher,
    generation: i64,
) {
    let builder = builder(2);
    let unchanged = refresh(refresher, &builder).await;
    exec(
        admin,
        "UPDATE youtube_live_time_finalizations SET attempts=2,
         next_attempt_at=now()+interval '3 hours' WHERE video_id='backlog-2'",
    )
    .await;
    let retried = refresh(refresher, &builder).await;
    exec(
        admin,
        "UPDATE youtube_live_time_finalizations
         SET outcome='exhausted',reason='identity_missing',completed_at=now(),next_attempt_at=NULL
         WHERE video_id='backlog-2'",
    )
    .await;
    let (batched, unbatched) = (
        finalization_videos(pool, 2).await,
        finalization_videos(pool, 0).await,
    );
    assert_eq!(
        (
            unchanged.generation,
            retried.generation,
            batched.len(),
            unbatched.len()
        ),
        (generation, generation, 2, 0)
    );
}

async fn first_backlog_batch(admin: &Pool, pool: &Pool) {
    let first = finalization_videos(pool, 2).await;
    let expected = Videos::from([
        (
            "backlog-1".to_owned(),
            at(admin, &LAST_BACKLOG_TURN, "backlog-1").await,
        ),
        (
            "backlog-2".to_owned(),
            at(admin, &BACKLOG_WAITING, "backlog-2").await,
        ),
    ]);
    assert_eq!(first, expected);
}

async fn partial_backlog_batch(admin: &Pool, pool: &Pool) {
    let partial = finalization_videos(pool, 2).await;
    let expected = Videos::from([
        (
            "backlog-1".to_owned(),
            at(admin, &SLEEPING, "backlog-1").await,
        ),
        (
            "backlog-2".to_owned(),
            at(admin, &LAST_BACKLOG_TURN, "backlog-2").await,
        ),
    ]);
    assert_eq!(partial, expected);
}

async fn rotated_backlog_batch(admin: &Pool, pool: &Pool) {
    let rotated = finalization_videos(pool, 2).await;
    assert_eq!(rotated.len(), 3);
    assert!(!rotated.contains_key("backlog-1"));
    assert_eq!(
        rotated["backlog-3"],
        at(admin, &LAST_BACKLOG_TURN, "backlog-3").await
    );
    assert_eq!(
        rotated["backlog-4"],
        at(admin, &BACKLOG_WAITING, "backlog-4").await
    );
}

#[tokio::test]
async fn time_finalization_backlog_rotates_only_after_first_results() {
    let (db, pool) = database().await;
    let admin = db.pool();
    seed_backlog(admin, 4).await;
    assert_eq!(finalization_videos(&pool, 0).await, Videos::new());
    first_backlog_batch(admin, &pool).await;
    let (mut refresher, builder) = (refresher(&pool), builder(2));
    let first = refresh(&mut refresher, &builder).await;
    exec(
        admin,
        "UPDATE youtube_live_time_finalizations SET outcome='finalized',completed_at=now(),retry_base_at=now(),
            last_attempt_at=now()
         WHERE video_id='backlog-1';
         UPDATE youtube_live_sessions SET times_source='provider' WHERE video_id='backlog-1'",
    )
    .await;
    let partial = refresh(&mut refresher, &builder).await;
    assert_eq!(
        (partial.generation, partial.sha256),
        (first.generation, first.sha256.clone())
    );
    partial_backlog_batch(admin, &pool).await;
    exec(
        admin,
        "UPDATE youtube_live_time_finalizations
         SET attempts=1,retry_base_at=now(),last_attempt_at=now(),next_attempt_at=now()+interval '30 minutes'
         WHERE video_id='backlog-2'",
    )
    .await;
    let rotated = refresh(&mut refresher, &builder).await;
    assert!(rotated.generation > first.generation);
    assert_ne!(rotated.sha256, first.sha256);
    rotated_backlog_batch(admin, &pool).await;
    assert_backlog_retry_membership(admin, &pool, &mut refresher, rotated.generation).await;
}

#[tokio::test]
async fn time_finalization_backlog_opens_the_next_batch_only_within_budget() {
    let (db, pool) = database().await;
    let admin = db.pool();
    seed_backlog(admin, 2002).await;
    exec(
        admin,
        "UPDATE youtube_live_time_finalizations
         SET attempts=1,retry_base_at=now()-interval '1 hour',last_attempt_at=now()-interval '1 hour',
             reason='identity_missing',next_attempt_at=now()+interval '2 hours'
         WHERE video_id IN (SELECT 'backlog-'||n FROM generate_series(1,2000) n)",
    )
    .await;
    let blocked = finalization_videos(&pool, 2).await;
    assert_eq!(blocked.len(), 2000);
    assert!(!blocked.contains_key("backlog-2001") && !blocked.contains_key("backlog-2002"));
    exec(
        admin,
        "UPDATE youtube_live_time_finalizations
         SET outcome='exhausted',completed_at=now(),last_attempt_at=now(),next_attempt_at=NULL
         WHERE video_id IN ('backlog-1','backlog-2')",
    )
    .await;
    let opened = finalization_videos(&pool, 2).await;
    let turn = opened["backlog-2001"].expect("turn");
    let expected_turn = SystemTime::now() + Duration::from_secs(6);
    let skew = turn
        .duration_since(expected_turn)
        .or_else(|_| expected_turn.duration_since(turn))
        .expect("skew");
    assert_eq!(opened.len(), 2000);
    assert_eq!(
        Some(turn),
        at(admin, &LAST_BACKLOG_TURN, "backlog-2001").await
    );
    assert!(skew < Duration::from_mins(1), "{skew:?}");
    assert_eq!(
        opened["backlog-2002"],
        at(admin, &BACKLOG_WAITING, "backlog-2002").await
    );
}

#[tokio::test]
async fn time_finalization_reader_population_stays_within_the_runtime_budget() {
    let (db, pool) = database().await;
    seed_backlog(db.pool(), 10_000).await;
    exec(
        db.pool(),
        "INSERT INTO youtube_live_sessions(video_id,channel_id,status,started_at,ended_at,status_observed_at,lifecycle_origin)
        SELECT 'new-'||n,'outside-roster','ENDED',now()-interval '2 hours',now()-interval '1 hour',
               now()-n*interval '1 second','observed' FROM generate_series(1,350) n;
        ANALYZE youtube_live_sessions;
        ANALYZE youtube_live_time_finalizations",
    )
    .await;
    let started = Instant::now();
    let videos = tokio::time::timeout(Duration::from_secs(1), finalization_videos(&pool, 200))
        .await
        .expect("reader within one second");
    let elapsed = started.elapsed();
    assert_eq!(videos.len(), 500, "{elapsed:?}");
    assert!(videos.contains_key("new-1") && videos.contains_key("new-300"));
    assert!(!videos.contains_key("new-301"));
    assert!(videos.contains_key("backlog-200") && !videos.contains_key("backlog-201"));
}

#[tokio::test]
async fn time_finalization_backlog_without_unattempted_rows_keeps_only_pending() {
    let (db, pool) = database().await;
    seed_backlog(db.pool(), 4).await;
    exec(
        db.pool(),
        "UPDATE youtube_live_time_finalizations
         SET deferrals=1,retry_base_at=now(),next_attempt_at=now()+interval '10 minutes';
         UPDATE youtube_live_time_finalizations
         SET outcome='members_only',completed_at=now(),next_attempt_at=NULL WHERE video_id='backlog-2';
         UPDATE youtube_live_sessions SET times_source='provider' WHERE video_id='backlog-3';
         UPDATE youtube_live_sessions SET started_at=NULL WHERE video_id='backlog-4'",
    )
    .await;
    let videos = finalization_videos(&pool, 2).await;
    assert_eq!(videos.keys().collect::<Vec<_>>(), vec!["backlog-1"]);
}

async fn finalization_text(pool: &Pool, metrics: &CollectionMetrics) -> String {
    let config = config();
    let mut projector = Projector::new(pool.clone(), &config).expect("projector");
    projector
        .refresh(SystemTime::now(), deadline())
        .await
        .expect("refresh");
    let store = Postgres::new(pool.clone(), &config, None);
    let snapshot = store
        .collection_snapshot(Duration::from_secs(90), deadline())
        .await
        .expect("collection snapshot");
    metrics.observe(Some(&snapshot), SystemTime::now());
    exposition(|families| metrics.export(families))
}

const OUTCOMES: &str = "hololive_youtube_collection_time_finalization_outcomes";
const QUEUE: &str = "hololive_youtube_collection_time_finalization_queue_length";
const DELAY: &str = "hololive_youtube_collection_time_finalization_recent_finalized";

fn finalization_values(text: &str) -> Vec<Option<f64>> {
    [
        format!("{QUEUE}{{queue=\"new\"}}"),
        format!("{QUEUE}{{queue=\"backlog\"}}"),
        format!("{OUTCOMES}{{outcome=\"pending\",reason=\"\"}}"),
        format!("{OUTCOMES}{{outcome=\"finalized\",reason=\"\"}}"),
        format!("{OUTCOMES}{{outcome=\"exhausted\",reason=\"identity_missing\"}}"),
        format!("{DELAY}{{le=\"1800\",queue=\"new\"}}"),
        format!("{DELAY}{{le=\"3600\",queue=\"new\"}}"),
        format!("{DELAY}{{le=\"+Inf\",queue=\"new\"}}"),
        format!("{DELAY}{{le=\"180\",queue=\"backlog\"}}"),
        format!("{DELAY}{{le=\"1800\",queue=\"backlog\"}}"),
        format!("{DELAY}{{le=\"+Inf\",queue=\"backlog\"}}"),
    ]
    .iter()
    .map(|series| sample(text, series))
    .collect()
}

#[tokio::test]
async fn time_finalization_metrics_reflect_queues_and_recent_delays() {
    let (db, pool) = database().await;
    seed_backlog(db.pool(), 4).await;
    exec(
        db.pool(),
        "UPDATE youtube_live_time_finalizations SET outcome='finalized',completed_at=now(),
            retry_base_at=now()-interval '20 minutes' WHERE video_id='backlog-1';
        UPDATE youtube_live_time_finalizations SET outcome='exhausted',reason='identity_missing',completed_at=now()
            WHERE video_id='backlog-2';
        INSERT INTO youtube_live_sessions(video_id,channel_id,status,started_at,status_observed_at,lifecycle_origin)
        SELECT id,'outside-roster','ENDED',now()-interval '3 days',now()-interval '50 minutes','observed'
        FROM unnest(ARRAY['new-final','new-old-final','new-empty','new-pending','old-empty','no-start']) id;
        UPDATE youtube_live_sessions SET status_observed_at=now()-interval '3 days'
            WHERE video_id IN ('new-pending','old-empty','new-old-final');
        UPDATE youtube_live_sessions SET started_at=NULL WHERE video_id='no-start';
        INSERT INTO youtube_live_time_finalizations(video_id,queue,outcome,completed_at)
        VALUES ('new-final','new','finalized',now()),('new-old-final','new','finalized',now()-interval '25 hours');
        INSERT INTO youtube_live_time_finalizations(video_id,queue,outcome,next_attempt_at)
        VALUES ('new-pending','new','pending',now()+interval '3 hours')",
    )
    .await;
    let metrics = CollectionMetrics::default();
    let first = finalization_text(&pool, &metrics).await;
    exec(
        db.pool(),
        "UPDATE youtube_live_time_finalizations SET outcome='reverted',reason=NULL WHERE video_id='backlog-2'",
    )
    .await;
    let second = finalization_text(&pool, &metrics).await;
    let want = [2.0, 2.0, 3.0, 3.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0].map(Some);
    assert_eq!(finalization_values(&first), want);
    assert_eq!(
        sample(
            &second,
            &format!("{OUTCOMES}{{outcome=\"reverted\",reason=\"\"}}")
        ),
        Some(1.0)
    );
    assert!(!second.contains("outcome=\"exhausted\""), "{second}");
}
