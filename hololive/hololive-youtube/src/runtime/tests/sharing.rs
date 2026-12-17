use hololive_dbtest::{TestDatabase, refresh_all_live_runtime_state_in};
use hololive_shared::postgres::{Lease, Pool, Querier, Statement};

use super::review::{
    ORACLE, assert_rows_equal, assert_semantic_equivalence, insert_legacy_format_receipt,
    seed_reviewable_legacy_video, symmetric_difference,
};
use super::support::exec;

const SOURCE_SHARING: &str = "INSERT INTO youtube_collection_projection_generations
    (status,row_count,projection_sha256,valid_until,activated_at)
    VALUES ('CURRENT',1,repeat('a',64),now()+interval '1 hour',now());
    INSERT INTO youtube_collection_targets
    (projection_generation,subject_key,observation_kind,priority,poll_interval_ms,enabled)
    SELECT generation,'fresh','live_snapshot',20,120000,true
    FROM youtube_collection_projection_generations";

pub async fn seed_source_sharing() -> TestDatabase {
    let db = TestDatabase::new().await;
    exec(db.pool(), SOURCE_SHARING).await;
    seed_reviewable_legacy_video(db.pool(), "shared-review").await;
    db
}

struct SourceCase {
    name: &'static str,
    before: &'static [&'static str],
    after: &'static [&'static str],
    want_closed: i64,
}

const fn case(
    name: &'static str,
    before: &'static [&'static str],
    after: &'static [&'static str],
    want_closed: i64,
) -> SourceCase {
    SourceCase {
        name,
        before,
        after,
        want_closed,
    }
}

const ADD_PENDING: &str = "INSERT INTO youtube_live_pending_ends
    (video_id,channel_id,kind,observation_id,effective_at,received_at,scheduled_for,negative_eligible,scope_covers)
    VALUES ('shared-review','fresh','SCOPED_ABSENCE',1,now()-interval '1 day',now(),now()-interval '1 day',true,true)";

const MATCHING_DUPLICATE: &str = "
    UPDATE youtube_live_sessions SET last_seen_at=coalesce(last_seen_at,now())+interval '1 microsecond'
    WHERE video_id='shared-review';
    INSERT INTO youtube_live_review_receipts
    (receipt_id,video_id,snapshot_sha256,original_snapshot,evidence_refs,disposition,operator_id,reason,recorded_at)
    SELECT '40000000-0000-0000-0000-000000000002','shared-review',snapshot_sha256,original_snapshot,
           evidence_refs,'closed_unresolved','test-operator','중복 의미 검토',now()-interval '6 hours'
    FROM youtube_live_review_snapshot('shared-review')";

const IDENTITY_CASES: [SourceCase; 8] = [
    case("unchanged", &[], &[], 1),
    case(
        "legacy_head_absent",
        &["DELETE FROM youtube_live_reconciliation_heads"],
        &[],
        1,
    ),
    case(
        "metadata_head_absent",
        &[
            "DELETE FROM youtube_live_reconciliation_heads",
            "UPDATE youtube_live_sessions SET lifecycle_origin='metadata_only'",
        ],
        &[],
        1,
    ),
    case(
        "observed_head_absent",
        &[
            "DELETE FROM youtube_live_reconciliation_heads",
            "UPDATE youtube_live_sessions SET lifecycle_origin='observed'",
        ],
        &[],
        0,
    ),
    case(
        "head_live",
        &["UPDATE youtube_live_reconciliation_heads SET status='LIVE'"],
        &[],
        0,
    ),
    case(
        "head_ended",
        &["UPDATE youtube_live_reconciliation_heads SET status='ENDED'"],
        &[],
        0,
    ),
    case(
        "ended_session_active_head",
        &["UPDATE youtube_live_sessions SET status='ENDED'"],
        &[],
        0,
    ),
    case(
        "orphan_active_head",
        &[
            "INSERT INTO youtube_live_reconciliation_heads(video_id,status) VALUES ('orphan-review','LIVE')",
        ],
        &[],
        1,
    ),
];

const FACT_CHANGE_CASES: [SourceCase; 9] = [
    case(
        "stale_title",
        &[],
        &["UPDATE youtube_live_sessions SET title='검토 뒤 제목'"],
        0,
    ),
    case(
        "stale_schedule",
        &[],
        &[
            "UPDATE youtube_live_sessions SET scheduled_start_time=scheduled_start_time+interval '1 hour'",
        ],
        0,
    ),
    case(
        "stale_positive_timestamp",
        &[],
        &[
            "UPDATE youtube_live_reconciliation_heads SET last_upcoming_positive_at=last_upcoming_positive_at+interval '1 microsecond'",
        ],
        0,
    ),
    case(
        "stale_availability",
        &[],
        &[
            "UPDATE youtube_video_availability SET availability='PUBLIC',method='player_public',unknown_reason=NULL,identity_confirmed=true",
        ],
        0,
    ),
    case(
        "positive_supersedes_availability",
        &[],
        &[
            "UPDATE youtube_video_availability SET scheduled_for=now()-interval '4 days',effective_at=now()-interval '4 days'",
        ],
        0,
    ),
    case(
        "availability_absent",
        &["DELETE FROM youtube_video_availability"],
        &[],
        0,
    ),
    case("pending_added", &[], &[ADD_PENDING], 0),
    case(
        "pending_changed",
        &[ADD_PENDING],
        &[
            "UPDATE youtube_live_pending_ends SET negative_eligible=false,effective_at=effective_at+interval '1 microsecond'",
        ],
        0,
    ),
    case(
        "pending_removed",
        &[ADD_PENDING],
        &["DELETE FROM youtube_live_pending_ends"],
        0,
    ),
];

const TECHNICAL_AND_RECEIPT_CASES: [SourceCase; 3] = [
    case(
        "technical_refresh",
        &[ADD_PENDING],
        &[
            "UPDATE youtube_live_sessions SET last_seen_at=now(),title_observed_at=now(),thumbnail_url='https://example.invalid/refreshed.jpg'",
            "UPDATE youtube_live_reconciliation_heads SET updated_at=now(),
             ignored_absence_scheduled_for=ARRAY(SELECT now()-n*interval '2 minutes' FROM generate_series(1,20000) n)",
            "UPDATE youtube_video_availability SET scheduled_for=now()-interval '1 hour',effective_at=now()-interval '1 hour',
             observed_at=now(),received_at=now(),evidence_sha256=repeat('b',64)",
            "UPDATE youtube_live_pending_ends SET received_at=received_at+interval '1 hour'",
        ],
        1,
    ),
    case("duplicate_latest_matching_receipts", &[], &[MATCHING_DUPLICATE], 1),
    case(
        "latest_receipt_stale_older_matching",
        &[],
        &["UPDATE youtube_live_sessions SET title='다른 검토 제목'", MATCHING_DUPLICATE, "UPDATE youtube_live_sessions SET title='legacy'"],
        1,
    ),
];

const SHARED_RECEIPT: &str = "INSERT INTO youtube_live_review_receipts
    (receipt_id,video_id,snapshot_sha256,original_snapshot,evidence_refs,disposition,operator_id,reason,recorded_at)
    SELECT '40000000-0000-0000-0000-000000000001','shared-review',snapshot_sha256,original_snapshot,
           evidence_refs,'closed_unresolved','test-operator','공유 원본 검토',now()-interval '2 days'
    FROM youtube_live_review_snapshot('shared-review')";

async fn run_all(querier: &impl Querier, statements: &[&str], name: &str) {
    for statement in statements {
        querier
            .batch_execute(statement)
            .await
            .unwrap_or_else(|error| panic!("{name}: {statement}: {error}"));
    }
}

fn fresh() -> Vec<String> {
    vec!["fresh".to_owned()]
}

async fn assert_source_case(lease: &mut Lease, case: &SourceCase) {
    let tx = lease.transaction().await.expect("tx");
    run_all(&tx, case.before, case.name).await;
    run_all(&tx, &[SHARED_RECEIPT], case.name).await;
    run_all(&tx, case.after, case.name).await;
    refresh_all_live_runtime_state_in(&tx).await;
    assert_semantic_equivalence(&tx, &fresh(), case.want_closed).await;
    tx.rollback().await.expect("rollback");
}

#[tokio::test]
async fn live_review_queries_share_sources_without_semantic_drift() {
    let db = seed_source_sharing().await;
    let mut lease = db.pool().acquire().await.expect("admin");
    let cases = IDENTITY_CASES
        .iter()
        .chain(&FACT_CHANGE_CASES)
        .chain(&TECHNICAL_AND_RECEIPT_CASES);
    for case in cases {
        assert_source_case(&mut lease, case).await;
    }
}

struct TypedCase {
    name: &'static str,
    before: &'static [&'static str],
    facts: &'static str,
    want_closed: i64,
}

const fn typed(
    name: &'static str,
    before: &'static [&'static str],
    facts: &'static str,
    want_closed: i64,
) -> TypedCase {
    TypedCase {
        name,
        before,
        facts,
        want_closed,
    }
}

const TYPED_CASES: [TypedCase; 21] = [
    typed(
        "absent_head_not_all_null_object",
        &["DELETE FROM youtube_live_reconciliation_heads"],
        r#"jsonb_set(current.facts,'{head}',youtube_live_review_semantic_facts('{"head":{}}'::jsonb)->'head')"#,
        0,
    ),
    typed(
        "absent_pending_not_all_null_object",
        &[],
        r#"jsonb_set(current.facts,'{pending}',youtube_live_review_semantic_facts('{"pending":{}}'::jsonb)->'pending')"#,
        0,
    ),
    typed("missing_null_root_key", &[], "current.facts-'pending'", 0),
    typed(
        "missing_null_nested_key",
        &[],
        "current.facts#-'{session,ended_at}'",
        0,
    ),
    typed(
        "extra_root_key",
        &[],
        r#"current.facts||'{"extra":null}'::jsonb"#,
        0,
    ),
    typed(
        "extra_nested_key",
        &[],
        "jsonb_set(current.facts,'{head,extra}','null'::jsonb)",
        0,
    ),
    typed(
        "numeric_string_not_number",
        &[],
        r#"jsonb_set(current.facts,'{head,consecutive_absence_slots}','"0"'::jsonb)"#,
        0,
    ),
    typed(
        "boolean_string_not_boolean",
        &["UPDATE youtube_live_sessions SET is_premiere=false"],
        r#"jsonb_set(current.facts,'{session,is_premiere}','"false"'::jsonb)"#,
        0,
    ),
    typed(
        "number_not_text",
        &[],
        "jsonb_set(current.facts,'{session,title}','123'::jsonb)",
        0,
    ),
    typed(
        "malformed_root_array",
        &[],
        "jsonb_build_array(current.facts)",
        0,
    ),
    typed("malformed_root_scalar", &[], "'true'::jsonb", 0),
    typed("malformed_root_null", &[], "'null'::jsonb", 0),
    typed(
        "malformed_nested_array",
        &[],
        "jsonb_set(current.facts,'{head}','[]'::jsonb)",
        0,
    ),
    typed(
        "malformed_nested_scalar",
        &[],
        r#"jsonb_set(current.facts,'{pending}','"invalid"'::jsonb)"#,
        0,
    ),
    typed(
        "malformed_boolean",
        &[],
        r#"jsonb_set(current.facts,'{session,is_premiere}','"not-a-boolean"'::jsonb)"#,
        0,
    ),
    typed(
        "malformed_numeric_object",
        &[],
        r#"jsonb_set(current.facts,'{head,consecutive_absence_slots}','{"value":0}'::jsonb)"#,
        0,
    ),
    typed(
        "malformed_epoch_string",
        &[],
        r#"jsonb_set(current.facts,'{session,started_at}','"not-a-number"'::jsonb)"#,
        0,
    ),
    typed(
        "numeric_scale",
        &[],
        "jsonb_set(current.facts,'{head,consecutive_absence_slots}','0.0'::jsonb)",
        1,
    ),
    typed(
        "out_of_source_range_numeric",
        &[],
        "jsonb_set(current.facts,'{head,last_absence_observation_id}','1e100'::jsonb)",
        0,
    ),
    typed(
        "infinite_epochs",
        &["UPDATE youtube_live_sessions SET started_at='infinity',live_first_seen_at='-infinity'"],
        "current.facts",
        1,
    ),
    typed(
        "large_exact_values",
        &[
            "UPDATE youtube_live_sessions SET started_at='294000-01-01 00:00:00.000001+00'",
            "UPDATE youtube_live_reconciliation_heads SET last_absence_observation_id=9223372036854775807",
        ],
        "current.facts",
        1,
    ),
];

fn typed_facts(facts: &str) -> String {
    format!(
        "TRUNCATE youtube_live_review_receipt_facts;
        INSERT INTO youtube_live_review_receipt_facts(receipt_id,video_id,recorded_at,facts)
        SELECT receipt.receipt_id,receipt.video_id,receipt.recorded_at,{facts}
        FROM youtube_live_review_receipts receipt
        CROSS JOIN LATERAL (
            SELECT youtube_live_review_semantic_facts(snapshot.original_snapshot) AS facts
            FROM youtube_live_review_snapshot(receipt.video_id) snapshot
        ) current
        WHERE receipt.receipt_id='50000000-0000-0000-0000-000000000001'"
    )
}

const TYPED_ROWS: Statement =
    Statement::asset("SELECT count(*) FROM youtube_live_review_receipt_facts");

const CURRENT_FACTS_DIFF: &str = "
    actual AS (
        SELECT video_id,facts,reviewable FROM youtube_live_review_current_facts(ARRAY['shared-review'])
    ), expected AS (
        SELECT 'shared-review'::text AS video_id,youtube_live_review_semantic_facts(original_snapshot) AS facts,reviewable
        FROM youtube_live_review_snapshot('shared-review')
    )";

const CURRENT_RECEIPTS_DIFF: &str = "
    actual AS (SELECT video_id,reviewed_at FROM youtube_live_review_current_receipts(ARRAY['shared-review'])),
    expected AS (SELECT video_id,reviewed_at FROM oracle_states WHERE reviewed_at IS NOT NULL)";

const CURRENT_RECEIPT_DIFF: &str = "
    actual AS (SELECT reviewed_at FROM youtube_live_review_current_receipt('shared-review')),
    expected AS (SELECT reviewed_at FROM oracle_states)";

fn diff(with: &str, columns: &str) -> String {
    symmetric_difference(with, columns, "expected")
}

async fn assert_function_equivalence(querier: &impl Querier) {
    assert_rows_equal(
        querier,
        diff(CURRENT_FACTS_DIFF, "video_id,facts,reviewable"),
        &[],
    )
    .await;
    let receipts = format!("{ORACLE}, {CURRENT_RECEIPTS_DIFF}");
    assert_rows_equal(querier, diff(&receipts, "video_id,reviewed_at"), &[]).await;
    let receipt = format!("{ORACLE}, {CURRENT_RECEIPT_DIFF}");
    assert_rows_equal(querier, diff(&receipt, "reviewed_at"), &[]).await;
}

async fn insert_typed_facts(querier: &impl Querier, case: &TypedCase) {
    run_all(querier, &[&typed_facts(case.facts)], case.name).await;
    let rows: i64 = querier
        .query_one(&TYPED_ROWS, &[])
        .await
        .expect("typed rows")
        .get(0);
    assert_eq!(rows, 1, "{}", case.name);
}

async fn assert_typed_case(lease: &mut Lease, case: &TypedCase) {
    let tx = lease.transaction().await.expect("tx");
    run_all(&tx, case.before, case.name).await;
    insert_typed_facts(&tx, case).await;
    refresh_all_live_runtime_state_in(&tx).await;
    assert_semantic_equivalence(&tx, &fresh(), case.want_closed).await;
    assert_function_equivalence(&tx).await;
    tx.rollback().await.expect("rollback");
}

#[tokio::test]
async fn live_review_typed_receipts_preserve_jsonb_consumer_semantics() {
    let db = seed_source_sharing().await;
    let admin: &Pool = db.pool();
    insert_legacy_format_receipt(
        admin,
        "50000000-0000-0000-0000-000000000001",
        "shared-review",
    )
    .await;
    let mut lease = admin.acquire().await.expect("admin");
    for case in &TYPED_CASES {
        assert_typed_case(&mut lease, case).await;
    }
}
