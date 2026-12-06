use hololive_dbtest::{TestDatabase, refresh_all_live_runtime_state};
use hololive_shared::postgres::{IsolationLevel, Pool, Querier, Statement, ToSql, TxOptions};

use super::collection::{FIXTURE, OBSERVABILITY};
use super::diagnostics::{lifecycle_text, records, state_mismatch};
use super::support::{database, exec, live_budget};

const LIVE_CHECK_VIDEOS: &str = include_str!("../queries/live_check_videos.sql");

const FULL_SNAPSHOT: &str = "
    SELECT jsonb_build_object('session',to_jsonb(session),'head',to_jsonb(head),
               'pending',to_jsonb(pending),'availability',to_jsonb(availability.*)) AS snapshot
    FROM youtube_live_sessions session
    LEFT JOIN youtube_live_reconciliation_heads head USING (video_id)
    LEFT JOIN youtube_live_pending_ends pending USING (video_id)
    LEFT JOIN youtube_video_availability availability USING (video_id)
    WHERE session.video_id = $1";

const MAX_SNAPSHOT_BYTES: i32 = 262_144;

fn leak(sql: String) -> Statement {
    Statement::asset(sql.leak())
}

pub async fn exec_for(pool: &Pool, video_id: &str, statements: &[&'static str]) {
    let lease = pool.acquire().await.expect("admin");
    for statement in statements {
        lease
            .execute(&Statement::asset(statement), &[&video_id])
            .await
            .unwrap_or_else(|error| panic!("{statement}: {error}"));
    }
    drop(lease);
    refresh_all_live_runtime_state(pool).await;
}

pub async fn seed_reviewable_legacy_video(pool: &Pool, video_id: &str) {
    exec_for(
        pool,
        video_id,
        &[
            "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,lifecycle_origin)
             VALUES ($1,'fresh','UPCOMING','legacy',now()-interval '2 days','legacy_unknown')",
            "INSERT INTO youtube_live_reconciliation_heads(video_id,status,last_upcoming_positive_at,last_upcoming_positive_seen_at)
             VALUES ($1,'UPCOMING',now()-interval '3 days',now()-interval '3 days')",
            "INSERT INTO youtube_video_availability
             (video_id,channel_id,provider,identity_confirmed,availability,method,unknown_reason,evidence_sha256,scheduled_for,effective_at,observed_at,received_at)
             VALUES ($1,'fresh','youtubejs',false,'UNKNOWN','unknown','identity_missing',repeat('a',64),
                     now()-interval '1 day',now()-interval '1 day',now()-interval '1 day',now()-interval '1 day')",
        ],
    )
    .await;
}

pub async fn insert_legacy_format_receipt(pool: &Pool, receipt_id: &str, video_id: &str) {
    let insert = leak(format!(
        "INSERT INTO youtube_live_review_receipts
         (receipt_id,video_id,snapshot_sha256,original_snapshot,evidence_refs,disposition,operator_id,reason)
         SELECT $2::text::uuid,$1,encode(sha256(convert_to(full_snapshot.snapshot::text,'UTF8')),'hex'),
                full_snapshot.snapshot,'{{}}','closed_unresolved','test-operator','기존 형식 검토'
         FROM (
             SELECT jsonb_set(full_row.snapshot,'{{availability}}',full_row.snapshot#>'{{availability,availability}}') AS snapshot
             FROM ({FULL_SNAPSHOT}) full_row
         ) full_snapshot"
    ));
    let mut lease = pool.acquire().await.expect("admin");
    let tx = lease.transaction().await.expect("tx");
    tx.batch_execute("SET LOCAL TIME ZONE 'Asia/Seoul'")
        .await
        .expect("time zone");
    tx.execute(&insert, &[&video_id, &receipt_id])
        .await
        .expect("legacy receipt");
    tx.commit().await.expect("commit");
    drop(lease);
    refresh_all_live_runtime_state(pool).await;
}

const RECORD_REVIEW: Statement = Statement::asset(
    "SELECT record_youtube_live_review($1::text::uuid,$2,$3,'test-operator','UNKNOWN 검토 종료')",
);

async fn record_live_review(pool: &Pool, receipt_id: &str, video_id: &str, digest: &str) -> bool {
    let mut lease = pool.acquire().await.expect("admin");
    let options = TxOptions {
        isolation: Some(IsolationLevel::ReadCommitted),
        ..TxOptions::default()
    };
    let tx = lease.transaction_with(options).await.expect("tx");
    if tx
        .execute(&RECORD_REVIEW, &[&receipt_id, &video_id, &digest])
        .await
        .is_err()
    {
        tx.rollback().await.expect("rollback");
        return false;
    }
    tx.commit().await.is_ok()
}

const CURRENT_RECEIPT: Statement =
    Statement::asset("SELECT reviewed_at IS NOT NULL FROM youtube_live_review_current_receipt($1)");

async fn live_review_closed(pool: &Pool, video_id: &str) -> bool {
    pool.acquire()
        .await
        .expect("admin")
        .query_one(&CURRENT_RECEIPT, &[&video_id])
        .await
        .expect("current receipt")
        .get(0)
}

pub const ORACLE: &str = "
    oracle_states AS MATERIALIZED (
        SELECT session.video_id,session.channel_id,session.status,session.scheduled_start_time,session.lifecycle_origin,
               head.status AS head_status,
               head.last_live_positive_at,head.last_live_positive_seen_at,
               head.last_upcoming_positive_at,head.last_upcoming_positive_seen_at,head.unresolvable_since,
               availability.effective_at AS availability_at,availability.observed_at AS checked_at,
               review.reviewed_at
        FROM youtube_live_sessions session
        LEFT JOIN youtube_live_reconciliation_heads head USING (video_id)
        LEFT JOIN youtube_video_availability availability USING (video_id)
        CROSS JOIN LATERAL (
            SELECT max(receipt.recorded_at) AS reviewed_at
            FROM youtube_live_review_snapshot(session.video_id) current
            JOIN youtube_live_review_receipt_facts receipt ON receipt.video_id=session.video_id
                AND receipt.facts=youtube_live_review_semantic_facts(current.original_snapshot)
            WHERE current.reviewable
        ) review
        WHERE (session.status IN ('LIVE','UPCOMING') OR head.status IN ('LIVE','UPCOMING'))
          AND EXISTS (
              SELECT 1 FROM youtube_collection_targets target
              JOIN youtube_collection_projection_generations generation ON generation.generation=target.projection_generation
              WHERE generation.status='CURRENT' AND generation.valid_until>statement_timestamp()
                AND target.enabled AND target.observation_kind='live_snapshot' AND target.subject_key=session.channel_id)
    )";

const LIFECYCLE_COLUMNS: &str = "live,upcoming,other,state_mismatch,past_due,past_due_7d,retained_total,
    metadata_only,legacy_unreviewed,closed_unresolved,never_checked,oldest_check_age,
    unresolved_unreviewed,legacy_not_due,metadata_never_checked,metadata_check_age,oldest_review_age";

const LIFECYCLE_EXPECTED: &str = "expected AS (
    SELECT count(*) FILTER (WHERE head_status='LIVE') AS live,
           count(*) FILTER (WHERE head_status='UPCOMING') AS upcoming,
           count(*) FILTER (WHERE head_status IS NULL OR head_status NOT IN ('LIVE','UPCOMING')) AS other,
           count(*) FILTER (WHERE (head_status IS NOT NULL AND head_status IS DISTINCT FROM status)
               OR (head_status IS NULL AND (status='LIVE' OR (status='UPCOMING' AND lifecycle_origin='observed')))) AS state_mismatch,
           count(*) FILTER (WHERE head_status='UPCOMING' AND scheduled_start_time<statement_timestamp()) AS past_due,
           count(*) FILTER (WHERE head_status='UPCOMING' AND scheduled_start_time<statement_timestamp()-interval '7 days') AS past_due_7d,
           count(*) AS retained_total,
           count(*) FILTER (WHERE status='UPCOMING' AND lifecycle_origin='metadata_only') AS metadata_only,
           count(*) FILTER (WHERE lifecycle_origin='legacy_unknown' AND reviewed_at IS NULL) AS legacy_unreviewed,
           count(*) FILTER (WHERE reviewed_at IS NOT NULL) AS closed_unresolved,
           count(*) FILTER (WHERE checked_at IS NULL AND lifecycle_origin='legacy_unknown' AND reviewed_at IS NULL) AS never_checked,
           coalesce(max(greatest(extract(epoch FROM statement_timestamp()-checked_at),0))
               FILTER (WHERE lifecycle_origin='legacy_unknown' AND reviewed_at IS NULL),0)::double precision AS oldest_check_age,
           count(*) FILTER (WHERE reviewed_at IS NULL AND ((lifecycle_origin='legacy_unknown'
               AND NOT coalesce(status='UPCOMING' AND scheduled_start_time>=statement_timestamp(),false))
               OR (status='UPCOMING' AND lifecycle_origin='metadata_only' AND scheduled_start_time<statement_timestamp() AND checked_at IS NOT NULL))) AS unresolved_unreviewed,
           count(*) FILTER (WHERE reviewed_at IS NULL AND lifecycle_origin='legacy_unknown'
               AND status='UPCOMING' AND scheduled_start_time>=statement_timestamp()) AS legacy_not_due,
           count(*) FILTER (WHERE lifecycle_origin='metadata_only' AND checked_at IS NULL) AS metadata_never_checked,
           coalesce(max(greatest(extract(epoch FROM statement_timestamp()-checked_at),0))
               FILTER (WHERE lifecycle_origin='metadata_only'),0)::double precision AS metadata_check_age,
           coalesce(max(greatest(extract(epoch FROM statement_timestamp()-reviewed_at),0))
               FILTER (WHERE reviewed_at IS NOT NULL),0)::double precision AS oldest_review_age
    FROM oracle_states
), expected_jobs AS (
    SELECT kind,@columns@ FROM (VALUES ('youtubejs_channel_live'),('youtubejs_channel_live_check'),
        ('youtubejs_video_live'),('community_collect'),('youtubejs_content'),('youtubejs_channel_metadata')) jobs(kind)
    CROSS JOIN expected
)";

const LIVE_CHECK_COLUMNS: &str =
    "video_id,channel_id,is_upcoming,as_of,positive_at,positive_seen_at,
    availability_at,availability_seen_at,unresolvable_since";

const LIVE_CHECK_EXPECTED: &str = "expected AS (
    SELECT video_id,channel_id,status='UPCOMING' AS is_upcoming,statement_timestamp() AS as_of,
           CASE WHEN status='LIVE' THEN last_live_positive_at ELSE last_upcoming_positive_at END AS positive_at,
           CASE WHEN status='LIVE' THEN last_live_positive_seen_at ELSE last_upcoming_positive_seen_at END AS positive_seen_at,
           CASE WHEN status='UPCOMING' THEN availability_at END AS availability_at,
           CASE WHEN status='UPCOMING' THEN checked_at END AS availability_seen_at,
           CASE WHEN status='UPCOMING' AND unresolvable_since>coalesce(greatest(last_upcoming_positive_at,last_live_positive_at),'-infinity')
                THEN unresolvable_since END AS unresolvable_since
    FROM oracle_states
    WHERE channel_id=ANY($1::text[]) AND (status='LIVE' OR (status='UPCOMING'
        AND (scheduled_start_time<statement_timestamp() OR (lifecycle_origin='legacy_unknown' AND scheduled_start_time IS NULL))
        AND reviewed_at IS NULL))
    ORDER BY video_id COLLATE \"C\" LIMIT $2
)";

fn embedded(sql: &str) -> &str {
    sql.trim().trim_end_matches(';')
}

pub fn symmetric_difference(with: &str, columns: &str, expected: &str) -> String {
    format!(
        "SELECT row_to_json(diff)::text FROM (WITH {with}
        (SELECT {columns} FROM actual EXCEPT ALL SELECT {columns} FROM {expected})
        UNION ALL
        (SELECT {columns} FROM {expected} EXCEPT ALL SELECT {columns} FROM actual)) diff"
    )
}

pub async fn assert_rows_equal(
    querier: &impl Querier,
    query: String,
    params: &[&(dyn ToSql + Sync)],
) {
    let rows = querier
        .query(&leak(query), params)
        .await
        .expect("oracle diff");
    let diff: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
    assert!(
        diff.is_empty(),
        "runtime query differs from snapshot semantic oracle: {diff:?}"
    );
}

const ORACLE_CLOSED: &str =
    "SELECT count(*) FILTER (WHERE reviewed_at IS NOT NULL) FROM oracle_states";

pub async fn assert_semantic_equivalence(
    querier: &impl Querier,
    channels: &[String],
    want_closed: i64,
) {
    let closed: i64 = querier
        .query_one(&leak(format!("WITH {ORACLE} {ORACLE_CLOSED}")), &[])
        .await
        .expect("oracle closed")
        .get(0);
    assert_eq!(
        closed, want_closed,
        "fixture must exercise the intended review state"
    );
    let expected = LIFECYCLE_EXPECTED.replace("@columns@", LIFECYCLE_COLUMNS);
    let lifecycle = format!(
        "{ORACLE}, actual AS ({}), {expected}",
        embedded(OBSERVABILITY)
    );
    let columns = format!("kind,{LIFECYCLE_COLUMNS}");
    let budget = i64::try_from(live_budget().as_millis()).expect("budget");
    assert_rows_equal(
        querier,
        symmetric_difference(&lifecycle, &columns, "expected_jobs"),
        &[&budget],
    )
    .await;
    let live_check = format!(
        "{ORACLE}, actual AS ({}), {LIVE_CHECK_EXPECTED}",
        embedded(LIVE_CHECK_VIDEOS)
    );
    let query = symmetric_difference(&live_check, LIVE_CHECK_COLUMNS, "expected");
    assert_rows_equal(querier, query, &[&channels, &1000_i64]).await;
}

const TECHNICAL_REFRESH: [&str; 3] = [
    "UPDATE youtube_live_sessions SET last_seen_at=now(),status_observed_at=now(),schedule_observed_at=now(),
            title_observed_at=now(),thumbnail_url='https://example.invalid/refreshed.jpg'
     WHERE video_id=$1",
    "UPDATE youtube_live_reconciliation_heads SET updated_at=now(),next_end_check_at=NULL,
            ignored_absence_scheduled_for=ARRAY(SELECT now()-n*interval '2 minutes' FROM generate_series(1,20000) n)
     WHERE video_id=$1",
    "UPDATE youtube_video_availability SET scheduled_for=now()-interval '1 hour',effective_at=now()-interval '1 hour',
            observed_at=now(),received_at=now(),updated_at=now(),evidence_sha256=repeat('b',64)
     WHERE video_id=$1",
];

type FactChange = (&'static str, &'static str, &'static str);

const FACT_CHANGES: [FactChange; 4] = [
    (
        "schedule",
        "UPDATE youtube_live_sessions SET scheduled_start_time=scheduled_start_time+interval '1 hour' WHERE video_id=$1",
        "UPDATE youtube_live_sessions SET scheduled_start_time=scheduled_start_time-interval '1 hour' WHERE video_id=$1",
    ),
    (
        "availability",
        "UPDATE youtube_video_availability SET availability='PUBLIC',method='player_public',unknown_reason=NULL,identity_confirmed=true WHERE video_id=$1",
        "UPDATE youtube_video_availability SET availability='UNKNOWN',method='unknown',unknown_reason='identity_missing',identity_confirmed=false WHERE video_id=$1",
    ),
    (
        "positive",
        "UPDATE youtube_live_reconciliation_heads SET last_upcoming_positive_at=last_upcoming_positive_at+interval '1 hour' WHERE video_id=$1",
        "UPDATE youtube_live_reconciliation_heads SET last_upcoming_positive_at=last_upcoming_positive_at-interval '1 hour' WHERE video_id=$1",
    ),
    (
        "status",
        "UPDATE youtube_live_sessions SET status='LIVE' WHERE video_id=$1",
        "UPDATE youtube_live_sessions SET status='UPCOMING' WHERE video_id=$1",
    ),
];

async fn apply(pool: &Pool, statement: &'static str, video_id: &str) -> u64 {
    pool.acquire()
        .await
        .expect("admin")
        .execute(&Statement::asset(statement), &[&video_id])
        .await
        .unwrap_or_else(|error| panic!("{statement}: {error}"))
}

async fn assert_fact_changes_reopen(pool: &Pool, video_id: &str) {
    for (name, change, revert) in FACT_CHANGES {
        assert_eq!(apply(pool, change, video_id).await, 1, "{name}");
        assert_review(pool, video_id, false, name).await;
        apply(pool, revert, video_id).await;
        assert_review(pool, video_id, true, name).await;
    }
}

fn lifecycle_delta(before: &str, after: &str, classification: &str) -> f64 {
    records(after, classification).expect("after")
        - records(before, classification).expect("before")
}

const LEGACY_VIDEO: &str = "review-legacy";
const OVERSIZED_VIDEO: &str = "review-oversized";

async fn assert_review(pool: &Pool, video_id: &str, closed: bool, context: &str) {
    assert_eq!(
        live_review_closed(pool, video_id).await,
        closed,
        "{context}"
    );
}

async fn review_then_refresh(admin: &Pool, pool: &Pool) -> (String, String) {
    let before = lifecycle_text(pool).await;
    insert_legacy_format_receipt(admin, "30000000-0000-0000-0000-000000000001", LEGACY_VIDEO).await;
    assert_review(admin, LEGACY_VIDEO, true, "receipt closes the review").await;
    exec_for(admin, LEGACY_VIDEO, &TECHNICAL_REFRESH).await;
    assert_review(
        admin,
        LEGACY_VIDEO,
        true,
        "technical refresh reopened an unchanged review",
    )
    .await;
    (before, lifecycle_text(pool).await)
}

#[tokio::test]
async fn live_review_survives_technical_refresh_and_reopens_on_facts() {
    let (db, pool) = database().await;
    let admin = db.pool();
    exec(admin, FIXTURE).await;
    refresh_all_live_runtime_state(admin).await;
    seed_reviewable_legacy_video(admin, LEGACY_VIDEO).await;
    assert_review(admin, LEGACY_VIDEO, false, "unreviewed legacy video").await;
    let (before, after) = review_then_refresh(admin, &pool).await;
    assert_eq!(
        [
            "closed_unresolved",
            "unresolved_unreviewed",
            "retained_total"
        ]
        .map(|class| lifecycle_delta(&before, &after, class)),
        [1.0, -1.0, 0.0]
    );
    assert_fact_changes_reopen(admin, LEGACY_VIDEO).await;
}

const OVERSIZED_DIGESTS: Statement = Statement::asset(
    "SELECT review.snapshot_sha256, octet_length(review.original_snapshot::text),
            encode(sha256(convert_to(full_snapshot.snapshot::text,'UTF8')),'hex'), octet_length(full_snapshot.snapshot::text)
     FROM youtube_live_review_snapshot($1) review
     CROSS JOIN (
        SELECT jsonb_build_object('session',to_jsonb(session),'head',to_jsonb(head),
                   'pending',to_jsonb(pending),'availability',to_jsonb(availability.*)) AS snapshot
        FROM youtube_live_sessions session
        LEFT JOIN youtube_live_reconciliation_heads head USING (video_id)
        LEFT JOIN youtube_live_pending_ends pending USING (video_id)
        LEFT JOIN youtube_video_availability availability USING (video_id)
        WHERE session.video_id = $1) full_snapshot",
);

const SNAPSHOT_DIGEST: Statement =
    Statement::asset("SELECT snapshot_sha256 FROM youtube_live_review_snapshot($1)");

const RECEIPT_SUMMARY: Statement = Statement::asset(
    "SELECT (receipt.original_snapshot#>>'{head,ignored_absence_summary,count}')::int,
            receipt.original_snapshot->'head' ? 'ignored_absence_scheduled_for',
            receipt.original_snapshot#>>'{head,ignored_absence_summary,sha256}',
            encode(sha256(convert_to(to_jsonb(head.ignored_absence_scheduled_for)::text,'UTF8')),'hex')
     FROM youtube_live_review_receipts receipt
     JOIN youtube_live_reconciliation_heads head USING (video_id)
     WHERE receipt.receipt_id='30000000-0000-0000-0000-000000000003'",
);

async fn snapshot_digest(pool: &Pool, video_id: &str) -> String {
    pool.acquire()
        .await
        .expect("admin")
        .query_one(&SNAPSHOT_DIGEST, &[&video_id])
        .await
        .expect("digest")
        .get(0)
}

async fn assert_bounded_snapshot(pool: &Pool, video_id: &str) -> String {
    let row = pool
        .acquire()
        .await
        .expect("admin")
        .query_one(&OVERSIZED_DIGESTS, &[&video_id])
        .await
        .expect("digests");
    let (digest, stored, full_digest, full): (String, i32, String, i32) =
        (row.get(0), row.get(1), row.get(2), row.get(3));
    assert!(
        full > MAX_SNAPSHOT_BYTES && stored < 16_384,
        "full={full} stored={stored}"
    );
    assert_eq!(
        full_digest, digest,
        "record CAS must still cover the full current facts"
    );
    digest
}

async fn assert_stale_digest_rejected(
    pool: &Pool,
    video_id: &str,
    receipt_id: &str,
    change: &'static str,
) {
    let digest = snapshot_digest(pool, video_id).await;
    apply(pool, change, video_id).await;
    assert!(
        !record_live_review(pool, receipt_id, video_id, &digest).await,
        "{change}"
    );
    assert!(!live_review_closed(pool, video_id).await, "{change}");
}

const GROW_ABSENCES: &str = "UPDATE youtube_live_reconciliation_heads
    SET ignored_absence_scheduled_for=ignored_absence_scheduled_for||now() WHERE video_id=$1";

#[tokio::test]
async fn live_review_records_an_oversized_head_with_a_bounded_snapshot() {
    let db = TestDatabase::new().await;
    let pool = db.pool();
    seed_reviewable_legacy_video(pool, OVERSIZED_VIDEO).await;
    apply(pool, "UPDATE youtube_live_reconciliation_heads
        SET ignored_absence_scheduled_for=ARRAY(SELECT now()-n*interval '2 minutes' FROM generate_series(1,17006) n)
        WHERE video_id=$1", OVERSIZED_VIDEO).await;
    assert_bounded_snapshot(pool, OVERSIZED_VIDEO).await;
    assert_stale_digest_rejected(
        pool,
        OVERSIZED_VIDEO,
        "30000000-0000-0000-0000-000000000002",
        GROW_ABSENCES,
    )
    .await;
    assert_stale_digest_rejected(pool, OVERSIZED_VIDEO, "30000000-0000-0000-0000-000000000004",
        "UPDATE youtube_video_availability SET observed_at=observed_at+interval '1 second' WHERE video_id=$1").await;
    let digest = snapshot_digest(pool, OVERSIZED_VIDEO).await;
    assert!(
        record_live_review(
            pool,
            "30000000-0000-0000-0000-000000000003",
            OVERSIZED_VIDEO,
            &digest
        )
        .await
    );
    assert!(live_review_closed(pool, OVERSIZED_VIDEO).await);
    let row = pool
        .acquire()
        .await
        .expect("admin")
        .query_one(&RECEIPT_SUMMARY, &[])
        .await
        .expect("summary");
    let (count, has_array, summary, array): (i32, bool, String, String) =
        (row.get(0), row.get(1), row.get(2), row.get(3));
    assert_eq!((count, has_array), (17_007, false));
    assert_eq!(array, summary);
    apply(pool, "UPDATE youtube_live_reconciliation_heads
        SET ignored_absence_scheduled_for=ignored_absence_scheduled_for||now(), updated_at=now() WHERE video_id=$1", OVERSIZED_VIDEO).await;
    assert!(live_review_closed(pool, OVERSIZED_VIDEO).await);
}

#[tokio::test]
async fn future_legacy_upcoming_stays_unknown_but_not_actionable() {
    let (db, pool) = database().await;
    let admin = db.pool();
    exec(admin, FIXTURE).await;
    refresh_all_live_runtime_state(admin).await;
    let before = lifecycle_text(&pool).await;
    exec(admin, "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,lifecycle_origin)
        VALUES ('legacy-future','fresh','UPCOMING','',now()+interval '60 days','legacy_unknown'),
               ('future-conflict','fresh','UPCOMING','',now()+interval '90 days','legacy_unknown'),
               ('legacy-past-due','fresh','UPCOMING','',now()-interval '1 day','legacy_unknown'),
               ('legacy-unscheduled','fresh','UPCOMING','',NULL,'legacy_unknown');
        INSERT INTO youtube_live_reconciliation_heads(video_id,status) VALUES ('future-conflict','LIVE')").await;
    refresh_all_live_runtime_state(admin).await;
    let after = lifecycle_text(&pool).await;
    let classes = [
        "retained_total",
        "legacy_unreviewed",
        "legacy_not_due",
        "unresolved_unreviewed",
    ];
    assert_eq!(
        classes.map(|class| lifecycle_delta(&before, &after, class)),
        [4.0, 4.0, 2.0, 2.0]
    );
    let mismatch =
        state_mismatch(&after).expect("after") - state_mismatch(&before).expect("before");
    assert!(
        (mismatch - 1.0).abs() < f64::EPSILON,
        "a future record contradicting its head remains a state mismatch: {mismatch}"
    );
}
