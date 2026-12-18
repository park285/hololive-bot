use std::time::{Duration, Instant, SystemTime};

use hololive_db::postgres::{Pool, Querier, Statement};
use hololive_dbtest::refresh_all_live_runtime_state;
use hololive_youtube_projection::{
    InputReader, LiveCheckVideoQuery, MAX_INPUT_LIVE_CHECK_VIDEO_COUNT, PolicyBuilder, Refresher,
    default_policy_schedules,
};

use super::super::collection::{CollectionMetrics, CollectionSample};
use super::super::store::{Postgres, Store};
use super::collection::{FIXTURE, snapshot};
use super::exposition::{exposition, sample};
use super::livecheck::{MEMBERS, ROSTER};
use super::support::{config, database, deadline, exec, live_budget};

pub async fn lifecycle_text(pool: &Pool) -> String {
    let full = snapshot(pool).await.expect("snapshot");
    let metrics = CollectionMetrics::default();
    metrics.observe(Some(&full), SystemTime::now());
    exposition(|families| metrics.export(families))
}

pub fn records(text: &str, classification: &str) -> Option<f64> {
    sample(
        text,
        &format!(
            "hololive_youtube_collection_lifecycle_records{{classification=\"{classification}\"}}"
        ),
    )
}

pub fn state_mismatch(text: &str) -> Option<f64> {
    sample(
        text,
        "hololive_youtube_collection_live_state_review_targets{reason=\"state_mismatch\"}",
    )
}

const REVIEW_SNAPSHOT: Statement =
    Statement::asset("SELECT snapshot_sha256 FROM youtube_live_review_snapshot('diag-legacy')");

async fn record_diagnostic_review(admin: &Pool) {
    let digest: String = admin
        .acquire()
        .await
        .expect("admin")
        .query_one(&REVIEW_SNAPSHOT, &[])
        .await
        .expect("review snapshot")
        .get(0);
    exec(
        admin,
        &format!(
            "BEGIN ISOLATION LEVEL READ COMMITTED;
             SELECT record_youtube_live_review('20000000-0000-0000-0000-000000000001','diag-legacy','{digest}','test-operator','UNKNOWN 검토 종료');
             COMMIT"
        ),
    )
    .await;
}

#[tokio::test]
async fn lifecycle_diagnostics_separate_missing_heads_and_exact_review() {
    let (db, pool) = database().await;
    let admin = db.pool();
    exec(admin, FIXTURE).await;
    exec(
        admin,
        "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,lifecycle_origin)
        VALUES ('diag-metadata','fresh','UPCOMING','','metadata_only'),
               ('diag-observed','fresh','UPCOMING','','observed'),
               ('diag-live','fresh','LIVE','','metadata_only'),
               ('diag-legacy','fresh','UPCOMING','','legacy_unknown');
        INSERT INTO youtube_video_availability
        (video_id,channel_id,provider,identity_confirmed,availability,method,unknown_reason,evidence_sha256,scheduled_for,effective_at,observed_at,received_at)
        VALUES ('diag-legacy','fresh','youtubejs',false,'UNKNOWN','unknown','identity_missing',repeat('a',64),now(),now(),now(),now())",
    )
    .await;
    refresh_all_live_runtime_state(admin).await;
    let before = lifecycle_text(&pool).await;
    record_diagnostic_review(admin).await;
    let after = lifecycle_text(&pool).await;
    exec(
        admin,
        "UPDATE youtube_live_sessions SET title='new metadata' WHERE video_id='diag-legacy'",
    )
    .await;
    refresh_all_live_runtime_state(admin).await;
    let changed = lifecycle_text(&pool).await;
    let legacy_before = records(&before, "legacy_unreviewed").expect("legacy before");
    assert_eq!(state_mismatch(&before), Some(5.0));
    assert_eq!(
        [
            records(&after, "closed_unresolved"),
            records(&after, "legacy_unreviewed"),
            records(&after, "metadata_only"),
            records(&after, "retained_total")
        ],
        [Some(1.0), Some(legacy_before - 1.0), Some(1.0), Some(11.0)]
    );
    assert_eq!(
        [
            records(&changed, "closed_unresolved"),
            state_mismatch(&changed),
            records(&changed, "legacy_unreviewed")
        ],
        [Some(0.0), Some(5.0), Some(legacy_before)]
    );
}

const POPULATION: i64 = 30_000;
const REVIEWED: i64 = 500;

const LIFECYCLE_POPULATION: &str = "INSERT INTO youtube_collection_projection_generations
    (status,row_count,projection_sha256,valid_until,activated_at)
    VALUES ('CURRENT',1,repeat('a',64),now()+interval '1 hour',now());
    INSERT INTO youtube_collection_targets
    (projection_generation,subject_key,observation_kind,priority,poll_interval_ms,enabled)
    SELECT generation,'load-channel','live_snapshot',20,120000,true
    FROM youtube_collection_projection_generations WHERE status='CURRENT';
    INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,lifecycle_origin)
    SELECT 'load-'||n,'load-channel','UPCOMING',repeat('x',500),'legacy_unknown'
    FROM generate_series(1,30000) n;
    INSERT INTO youtube_live_reconciliation_heads(video_id,status)
    SELECT video_id,'UPCOMING' FROM youtube_live_sessions;
    ANALYZE youtube_collection_targets;
    ANALYZE youtube_live_sessions;
    ANALYZE youtube_live_reconciliation_heads;
    ANALYZE youtube_live_review_receipts";

const LIFECYCLE_AVAILABILITY: &str = "INSERT INTO youtube_video_availability
    (video_id,channel_id,provider,identity_confirmed,availability,method,unknown_reason,evidence_sha256,
     scheduled_for,effective_at,observed_at,received_at)
    SELECT 'load-'||n,'load-channel','youtubejs',false,'UNKNOWN','unknown','identity_missing',repeat('a',64),
           now(),now(),now(),now() FROM generate_series(1,500) n";

const LIFECYCLE_RECEIPTS: &str = "BEGIN ISOLATION LEVEL READ COMMITTED;
    SELECT record_youtube_live_review(md5('current-'||n)::uuid,'load-'||n,snapshot.snapshot_sha256,
               'test-operator','현재 snapshot 검토')
    FROM generate_series(1,500) n
    CROSS JOIN LATERAL youtube_live_review_snapshot('load-'||n) snapshot;
    COMMIT;
    INSERT INTO youtube_live_review_receipts
    (receipt_id,video_id,snapshot_sha256,original_snapshot,evidence_refs,disposition,operator_id,reason)
    SELECT md5('historical-'||n||'-'||revision)::uuid,'load-'||n,
           encode(sha256(convert_to(jsonb_build_object('historical_revision',revision)::text,'UTF8')),'hex'),
           jsonb_build_object('historical_revision',revision),'{}','closed_unresolved','test-operator','과거 snapshot 검토'
    FROM generate_series(1,500) n CROSS JOIN generate_series(1,30) revision;
    UPDATE youtube_live_reconciliation_heads
    SET ignored_absence_scheduled_for = ARRAY(
        SELECT '2026-01-01'::timestamptz + slot * INTERVAL '2 minutes'
        FROM generate_series(1,17006) slot)
    WHERE video_id IN (SELECT 'load-'||n FROM generate_series(1,53) n);
    ANALYZE youtube_live_review_receipts";

pub async fn seed_lifecycle_receipts(admin: &Pool) {
    exec(admin, LIFECYCLE_AVAILABILITY).await;
    exec(admin, LIFECYCLE_RECEIPTS).await;
}

fn lifecycle_counts(sample: &CollectionSample) -> [i64; 5] {
    let live = &sample.live;
    [
        live.records.retained_total,
        live.states[1],
        live.records.legacy_unreviewed,
        live.records.closed_unresolved,
        live.state_mismatch,
    ]
}

async fn seed_lifecycle(admin: &Pool, with_receipts: bool) -> i64 {
    exec(admin, LIFECYCLE_POPULATION).await;
    refresh_all_live_runtime_state(admin).await;
    if !with_receipts {
        return 0;
    }
    seed_lifecycle_receipts(admin).await;
    REVIEWED
}

async fn lifecycle_snapshot_within_budget(with_receipts: bool) {
    let (db, pool) = database().await;
    let reviewed = seed_lifecycle(db.pool(), with_receipts).await;
    let store = Postgres::new(pool, &config(), None);
    let started = Instant::now();
    let (samples, _) = store
        .collection_snapshot(live_budget(), started + Duration::from_secs(1))
        .await
        .expect("snapshot within one second");
    let elapsed = started.elapsed();
    assert_eq!(samples.len(), 6, "{elapsed:?}");
    assert_eq!(
        lifecycle_counts(&samples[0]),
        [POPULATION, POPULATION, POPULATION - reviewed, reviewed, 0],
        "{elapsed:?}"
    );
}

#[tokio::test]
async fn collection_lifecycle_snapshot_stays_within_budget_without_receipts() {
    lifecycle_snapshot_within_budget(false).await;
}

#[tokio::test]
async fn collection_lifecycle_snapshot_stays_within_budget_with_many_receipts() {
    lifecycle_snapshot_within_budget(true).await;
}

const REVIEW_FIXTURE: &str = "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,lifecycle_origin)
    VALUES ('live','review-channel','LIVE','','observed'),
           ('review-current','review-channel','UPCOMING','','legacy_unknown'),
           ('review-changed','review-channel','UPCOMING','','legacy_unknown'),
           ('positive-upcoming','review-channel','UPCOMING','','legacy_unknown'),
           ('unreviewed','review-channel','UPCOMING','','legacy_unknown');
    INSERT INTO youtube_video_availability
    (video_id,channel_id,provider,identity_confirmed,availability,method,unknown_reason,evidence_sha256,
     scheduled_for,effective_at,observed_at,received_at)
    SELECT video_id,'review-channel','youtubejs',false,'UNKNOWN','unknown','identity_missing',repeat('a',64),
           now(),now(),now(),now()
    FROM youtube_live_sessions WHERE video_id IN ('review-current','review-changed');
    INSERT INTO youtube_live_review_receipts
    (receipt_id,video_id,snapshot_sha256,original_snapshot,evidence_refs,disposition,operator_id,reason)
    SELECT md5(video_id)::uuid,video_id,snapshot.snapshot_sha256,snapshot.original_snapshot,
           snapshot.evidence_refs,'closed_unresolved','test-operator','현재 snapshot 검토'
    FROM youtube_live_sessions session
    CROSS JOIN LATERAL youtube_live_review_snapshot(session.video_id) snapshot
    WHERE session.video_id IN ('review-current','review-changed');
    UPDATE youtube_live_sessions SET title='changed' WHERE video_id='review-changed';
    INSERT INTO youtube_live_reconciliation_heads(video_id,status,unresolvable_since)
    VALUES ('live','LIVE',now() - interval '2 hours'),('unreviewed','UPCOMING',now() - interval '2 hours');
    INSERT INTO youtube_live_reconciliation_heads(video_id,status,last_upcoming_positive_at,last_upcoming_positive_seen_at)
    VALUES ('positive-upcoming','UPCOMING',now() - interval '1 hour',now() - interval '1 hour')";

type ReviewRow = (String, bool, bool, bool);

async fn review_rows(pool: &Pool) -> Vec<ReviewRow> {
    let mut lease = pool.acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("tx");
    let query = LiveCheckVideoQuery {
        operational_channel_ids: vec!["review-channel".to_owned()],
        freshness_budget: live_budget(),
    };
    let videos = ROSTER.live_check_videos(&tx, &query).await.expect("videos");
    videos
        .into_iter()
        .map(|video| {
            assert_eq!(video.channel_id, "review-channel");
            let slowed = video.unresolvable_for > Duration::from_hours(1);
            assert!(slowed || video.unresolvable_for.is_zero(), "{video:?}");
            (
                video.video_id,
                video.is_upcoming,
                slowed,
                video.not_before.is_some(),
            )
        })
        .collect()
}

#[tokio::test]
async fn live_check_videos_exclude_only_matched_reviews() {
    let (db, pool) = database().await;
    exec(db.pool(), REVIEW_FIXTURE).await;
    refresh_all_live_runtime_state(db.pool()).await;
    let row = |id: &str, upcoming, slowed, fresh| (id.to_owned(), upcoming, slowed, fresh);
    assert_eq!(
        review_rows(&pool).await,
        vec![
            row("live", false, false, false),
            row("positive-upcoming", true, false, true),
            row("review-changed", true, false, true),
            row("unreviewed", true, true, false),
        ]
    );
}

const CURRENT_VIDEOS: Statement = Statement::asset(
    "SELECT g.generation, count(t.subject_key) FILTER (WHERE t.observation_kind = 'video_live_check')
     FROM youtube_collection_projection_generations g
     JOIN youtube_collection_targets t ON t.projection_generation = g.generation
     WHERE g.status = 'CURRENT' AND g.valid_until > statement_timestamp()
     GROUP BY g.generation",
);

fn invalid_input(error: &hololive_youtube_projection::Error) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(node) = current {
        if matches!(
            node.downcast_ref(),
            Some(hololive_youtube_projection::Error::Invalid(_))
        ) {
            return true;
        }
        current = node.source();
    }
    false
}

#[tokio::test]
async fn live_check_overflow_preserves_the_last_good_projection() {
    let (db, pool) = database().await;
    let admin = db.pool();
    exec(admin, MEMBERS).await;
    exec(admin, "INSERT INTO youtube_live_sessions(video_id, channel_id, status, lifecycle_origin) VALUES ('overflow-0000', 'UC_tp_stale_ops', 'LIVE', 'observed')").await;
    refresh_all_live_runtime_state(admin).await;
    let mut refresher = Refresher::new(pool, Duration::from_hours(1)).expect("refresher");
    let builder = PolicyBuilder {
        reader: ROSTER,
        schedules: default_policy_schedules(),
    };
    let last_good = refresher
        .refresh(&builder, SystemTime::now(), deadline())
        .await
        .expect("refresh");
    exec(
        admin,
        &format!(
            "INSERT INTO youtube_live_sessions(video_id, channel_id, status, lifecycle_origin)
             SELECT 'overflow-' || lpad(n::text, 4, '0'), 'UC_tp_stale_ops', CASE WHEN n % 2 = 0 THEN 'LIVE' ELSE 'UPCOMING' END,
                    CASE WHEN n % 2 = 0 THEN 'observed' ELSE 'metadata_only' END
             FROM generate_series(1, {MAX_INPUT_LIVE_CHECK_VIDEO_COUNT}) n;
             UPDATE youtube_live_sessions SET scheduled_start_time = statement_timestamp() - INTERVAL '1 hour' WHERE status = 'UPCOMING'"
        ),
    )
    .await;
    refresh_all_live_runtime_state(admin).await;
    let error = refresher
        .refresh(&builder, SystemTime::now(), deadline())
        .await
        .expect_err("overflow");
    let row = admin
        .acquire()
        .await
        .expect("admin")
        .query_one(&CURRENT_VIDEOS, &[])
        .await
        .expect("current");
    let (current, videos): (i64, i64) = (row.get(0), row.get(1));
    assert!(error.is_input_read() && invalid_input(&error), "{error:?}");
    assert_eq!((current, videos), (last_good.generation, 1));
}
