use std::collections::HashMap;
use std::time::{Duration, UNIX_EPOCH};

use hololive_db::postgres::{Json, Querier, Statement, Tx};
use serde_json::Value;

use super::super::model::TargetSpec;
use super::super::store::LOCK_GUARD;
use super::support::{Fixture, Static, capacity_targets, must_refresh, projection_now};

const EXTEND_TARGETS_SQL: &str = include_str!("../queries/extend_targets.sql");
const SEED_RETIRED: Statement = Statement::asset(
    "WITH retired AS (
         INSERT INTO youtube_collection_projection_generations(status, row_count, projection_sha256, valid_until, activated_at)
         SELECT 'RETIRED', row_count, projection_sha256, valid_until, activated_at
         FROM youtube_collection_projection_generations CROSS JOIN generate_series(1, 80)
         WHERE generation = $1 RETURNING generation
     )
     INSERT INTO youtube_collection_targets(projection_generation, subject_key, observation_kind, priority,
                                            poll_interval_ms, enabled, member_since_generation, created_at, not_before)
     SELECT retired.generation, target.subject_key, target.observation_kind, target.priority, target.poll_interval_ms,
            target.enabled, target.member_since_generation, target.created_at, target.not_before
     FROM retired CROSS JOIN youtube_collection_targets target WHERE target.projection_generation = $1",
);
const PLAN_TUPLES: Statement = Statement::asset(
    "SELECT subject_key || ':' || observation_kind, xmin::text || ':' || ctid::text
     FROM youtube_collection_targets WHERE projection_generation = $1",
);
const CHANGED_ELIGIBILITY: Statement = Statement::asset(
    "SELECT count(*) FROM youtube_collection_targets WHERE projection_generation = $1 AND not_before = $2",
);
const PLAN_COUNTS: Statement = Statement::asset(
    "SELECT generic_plans, custom_plans FROM pg_prepared_statements WHERE name = 'extend_target_plan'",
);
const RETIRED_ELIGIBILITY: Statement = Statement::asset(
    "SELECT count(*) FROM youtube_collection_targets target
     JOIN youtube_collection_projection_generations generation ON generation.generation = target.projection_generation
     WHERE generation.status = 'RETIRED' AND target.not_before IS NOT NULL",
);

fn execution(generation: i64, targets: &[TargetSpec]) -> String {
    let quoted = |values: Vec<String>| values.join(",");
    let subjects = quoted(
        targets
            .iter()
            .map(|t| format!("'{}'", t.subject_key))
            .collect(),
    );
    let kinds = quoted(
        targets
            .iter()
            .map(|t| format!("'{}'", t.kind.as_str()))
            .collect(),
    );
    let stamps = quoted(
        targets
            .iter()
            .map(|t| {
                t.not_before.map_or_else(
                    || "NULL".to_owned(),
                    |at| {
                        format!(
                            "to_timestamp({})",
                            at.duration_since(UNIX_EPOCH).expect("epoch").as_secs()
                        )
                    },
                )
            })
            .collect(),
    );
    format!(
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) EXECUTE extend_target_plan({generation},ARRAY[{subjects}]::text[],ARRAY[{kinds}]::text[],ARRAY[{stamps}]::timestamptz[])"
    )
}

async fn tuples(tx: &Tx<'_>, generation: i64) -> HashMap<String, String> {
    let rows = tx
        .query(&PLAN_TUPLES, &[&generation])
        .await
        .expect("tuples");
    rows.iter().map(|row| (row.get(0), row.get(1))).collect()
}

async fn explain_within_buffer_bound(tx: &Tx<'_>, sql: &str) {
    let row = tx.query_one_unprepared(sql).await.expect("explain");
    let Json(plans): Json<Value> = row.get(0);
    let plan = &plans[0]["Plan"];
    let blocks = |name: &str| plan[name].as_i64().unwrap_or_default();
    assert!(
        blocks("Shared Hit Blocks") + blocks("Shared Read Blocks") <= 100,
        "range scan expected: {plan}"
    );
    assert_eq!(
        blocks("Temp Read Blocks") + blocks("Temp Written Blocks"),
        0
    );
}

async fn prepare(tx: &Tx<'_>, mode: &str) {
    tx.execute(&LOCK_GUARD, &[]).await.expect("guard");
    tx.batch_execute(&format!("SET LOCAL plan_cache_mode = {mode}"))
        .await
        .expect("mode");
    let prepare = format!(
        "PREPARE extend_target_plan(bigint,text[],text[],timestamptz[]) AS {EXTEND_TARGETS_SQL}"
    );
    tx.batch_execute(&prepare).await.expect("prepare");
}

async fn plan_counts(tx: &Tx<'_>) -> (i64, i64) {
    let row = tx.query_one(&PLAN_COUNTS, &[]).await.expect("plan counts");
    (row.get(0), row.get(1))
}

async fn changed_eligibility(tx: &Tx<'_>, generation: i64, spec: &TargetSpec) -> i64 {
    let row = tx
        .query_one(&CHANGED_ELIGIBILITY, &[&generation, &spec.not_before])
        .await
        .expect("count");
    row.get(0)
}

async fn first_execution(
    tx: &Tx<'_>,
    generation: i64,
    targets: &mut [TargetSpec],
) -> (String, HashMap<String, String>) {
    let before = tuples(tx, generation).await;
    targets[0].not_before = Some(projection_now() + Duration::from_mins(1));
    let sql = execution(generation, targets);
    explain_within_buffer_bound(tx, &sql).await;
    let after = tuples(tx, generation).await;
    let changed = after
        .iter()
        .filter(|(key, tuple)| before.get(*key) != Some(tuple))
        .count();
    let eligible = changed_eligibility(tx, generation, &targets[0]).await;
    assert_eq!(
        (changed, eligible),
        (1, 1),
        "only changed eligibility may create a new tuple"
    );
    (sql, after)
}

async fn repeated_execution(
    tx: &Tx<'_>,
    generation: i64,
    sql: &str,
    after: &HashMap<String, String>,
) {
    explain_within_buffer_bound(tx, sql).await;
    assert_eq!(&tuples(tx, generation).await, after);
}

async fn finish(tx: Tx<'_>, mode: &str) {
    let expected = if mode == "force_generic_plan" {
        (2, 0)
    } else {
        (0, 2)
    };
    assert_eq!(plan_counts(&tx).await, expected, "{mode}");
    tx.batch_execute("DEALLOCATE extend_target_plan")
        .await
        .expect("deallocate");
    tx.rollback().await.expect("rollback");
}

async fn plan_mode(f: &Fixture, mode: &str, generation: i64, targets: &mut [TargetSpec]) {
    let mut lease = f.db.pool().acquire().await.expect("admin");
    let tx = lease.transaction().await.expect("tx");
    prepare(&tx, mode).await;
    let (sql, after) = first_execution(&tx, generation, targets).await;
    repeated_execution(&tx, generation, &sql, &after).await;
    finish(tx, mode).await;
}

#[tokio::test]
async fn extend_targets_stays_within_current_range_buffer_bound() {
    let f = Fixture::new().await;
    let mut refresher = f.refresher(Duration::from_hours(1));
    let (mut targets, reasons) = capacity_targets(600);
    let first = must_refresh(
        &mut refresher,
        &Static::new(&targets, &reasons),
        projection_now(),
    )
    .await;
    f.exec(&SEED_RETIRED, &[&first.generation]).await;
    f.batch("ANALYZE youtube_collection_targets").await;
    for mode in ["force_custom_plan", "force_generic_plan"] {
        plan_mode(&f, mode, first.generation, &mut targets).await;
    }
    assert_eq!(f.eligibility(first.generation).await, 1);
    let lease = f.db.pool().acquire().await.expect("admin");
    let retired: i64 = lease
        .query_one(&RETIRED_ELIGIBILITY, &[])
        .await
        .expect("retired")
        .get(0);
    assert_eq!(retired, 0);
}
