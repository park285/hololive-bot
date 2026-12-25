use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Json, Querier, Statement, ToSql};
use hololive_model::contracts::sourceobservation::ObservationKind;
use serde_json::Value;

use super::super::{CLAIM_OBSERVATIONS, MAX_ATTEMPTS};
use super::support::{
    CHANNEL, Fixture, claim_options, community_envelope, community_lease, deadline,
};

const MODES: [&str; 2] = ["force_custom_plan", "force_generic_plan"];
const EXPLAIN_CURRENT_SLOT: Statement = Statement::asset(concat!(
    "EXPLAIN (ANALYZE, FORMAT JSON) ",
    include_str!("../queries/repository_live_absence_current_slot.sql")
));
const EXPLAIN_DELETE_QUEUE: Statement = Statement::asset(concat!(
    "EXPLAIN (ANALYZE, FORMAT JSON) ",
    include_str!("../queries/delete_queue_batch.sql")
));

#[derive(Default)]
struct Stats {
    seq_scan: bool,
    indexes: Vec<String>,
    examined: f64,
}

impl Stats {
    fn collect(&mut self, node: &Value, relation: &str) {
        if text(node, "Relation Name") == relation {
            self.seq_scan |= text(node, "Node Type") == "Seq Scan";
            self.examined += examined(node);
        }
        let index = text(node, "Index Name");
        if !index.is_empty() {
            self.indexes.push(index.to_owned());
        }
        for child in children(node) {
            self.collect(child, relation);
        }
    }
}

async fn plan(
    fixture: &Fixture,
    mode: &str,
    budget: &str,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Value {
    let mut admin = fixture.admin().await;
    let tx = admin.transaction().await.expect("begin");
    let set: &'static str = format!("SET LOCAL plan_cache_mode = {mode}").leak();
    tx.execute(&Statement::asset(set), &[])
        .await
        .expect("plan cache mode");
    tx.query_one(
        &Statement::asset("SELECT set_config('statement_timeout', $1, true)"),
        &[&budget],
    )
    .await
    .expect("statement budget");
    let plan: Json<Value> = tx
        .query_one(statement, params)
        .await
        .expect("explain")
        .get(0);
    plan.0[0]["Plan"].clone()
}

async fn explain(
    fixture: &Fixture,
    mode: &str,
    relation: &str,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Stats {
    let plan = plan(fixture, mode, "30s", statement, params).await;
    let mut stats = Stats::default();
    stats.collect(&plan, relation);
    stats
}

fn examined(node: &Value) -> f64 {
    let number = |key: &str| node.get(key).and_then(Value::as_f64).unwrap_or_default();
    let rows = number("Actual Rows")
        + number("Rows Removed by Filter")
        + number("Rows Removed by Index Recheck");
    rows * number("Actual Loops")
}

fn children(node: &Value) -> impl Iterator<Item = &Value> {
    node.get("Plans")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn text<'a>(node: &'a Value, key: &str) -> &'a str {
    node.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn claim_visits(node: &Value, ctes: &[&str], in_scope: bool) -> f64 {
    let in_scope = in_scope || ctes.contains(&text(node, "Subplan Name"));
    let relation = text(node, "Relation Name");
    let cte = text(node, "CTE Name");
    let queued = relation == "source_observation_queue" || relation == "source_observations";
    let own = if (in_scope && queued) || (!cte.is_empty() && ctes.contains(&cte)) {
        examined(node)
    } else {
        0.0
    };
    own + children(node)
        .map(|child| claim_visits(child, ctes, in_scope))
        .sum::<f64>()
}

fn observation_rows(node: &Value) -> f64 {
    let number = |key: &str| node.get(key).and_then(Value::as_f64).unwrap_or_default();
    let own = if text(node, "Relation Name") == "source_observations" {
        number("Actual Rows") * number("Actual Loops")
    } else {
        0.0
    };
    own + children(node).map(observation_rows).sum::<f64>()
}

#[tokio::test]
async fn live_absence_current_slot_lookup_reads_the_slot_not_channel_history() {
    let fixture = Fixture::new().await;
    let current = SystemTime::UNIX_EPOCH + Duration::from_hours(497_328);
    fixture
        .execute(
            "INSERT INTO youtube_live_absence_slots
             SELECT g, $1::timestamptz - g * INTERVAL '1 minute', decode(repeat('a', 64), 'hex'),
                    $1::timestamptz - g * INTERVAL '1 minute', $1::timestamptz, decode(repeat('b', 64), 'hex'),
                    jsonb_build_object('requested_channel_ids', jsonb_build_array($2::text))
             FROM generate_series(0, 20000) AS g",
            &[&current, &CHANNEL],
        )
        .await;
    fixture
        .execute("ANALYZE youtube_live_absence_slots", &[])
        .await;
    let channels = vec![CHANNEL.to_owned()];
    for mode in MODES {
        let stats = explain(
            &fixture,
            mode,
            "youtube_live_absence_slots",
            &EXPLAIN_CURRENT_SLOT,
            &[&current, &channels],
        )
        .await;
        assert!(
            stats.examined <= 16.0,
            "{mode}: examined {}",
            stats.examined
        );
    }
}

async fn seed_queue_history(fixture: &Fixture) -> i64 {
    let proof = community_lease(fixture).await;
    let first = fixture
        .publish(&community_envelope(&proof, &["seed"]))
        .await;
    fixture
        .execute(
            "INSERT INTO source_observations (
                 provider_id, observation_kind_id, subject_key, observation_key, schema_version, contract_generation,
                 scheduled_for, observed_at, scope_sha256, completeness_id, continuity_id, payload_id,
                 evidence_sha256, provenance_id, fence_epoch, projection_generation
             )
             SELECT provider_id, observation_kind_id, 'UC_backlog_' || (n % 200), sha256(('backlog-' || n)::bytea),
                    schema_version, contract_generation, scheduled_for - n * INTERVAL '1 minute', observed_at,
                    scope_sha256, completeness_id, continuity_id, payload_id, evidence_sha256,
                    provenance_id, fence_epoch, projection_generation
             FROM source_observations CROSS JOIN generate_series(1, 20000) AS n
             WHERE id = $1",
            &[&first],
        )
        .await;
    fixture
        .execute(
            "INSERT INTO source_observation_queue (observation_id, available_at, status, processed_at, attempt_count)
             SELECT id, NOW() - INTERVAL '1 hour', 'PROCESSED', NOW() - INTERVAL '30 minutes', 1
             FROM source_observations WHERE id <> $1",
            &[&first],
        )
        .await;
    fixture
        .execute(
            "UPDATE source_observation_queue
             SET status = 'DEAD_LETTER', processed_at = NULL,
                 dead_lettered_at = NOW() - CASE WHEN observation_id / 50 % 2 = 0 THEN INTERVAL '60 days' ELSE INTERVAL '1 hour' END
             WHERE observation_id % 50 = 1",
            &[],
        )
        .await;
    fixture
        .execute(
            "UPDATE source_observation_queue SET processed_at = NOW() - INTERVAL '30 days'
             WHERE status = 'PROCESSED' AND observation_id % 100 = 0",
            &[],
        )
        .await;
    fixture
        .execute("ANALYZE source_observation_queue", &[])
        .await;
    first
}

#[tokio::test]
async fn queue_retention_delete_reads_only_expired_rows_through_retention_indexes() {
    let fixture = Fixture::new().await;
    seed_queue_history(&fixture).await;
    let before = SystemTime::now() - Duration::from_hours(7 * 24);
    let expired: i64 = fixture
        .scalar(
            "SELECT count(*) FROM source_observation_queue
             WHERE (status = 'PROCESSED' AND processed_at < $1) OR (status = 'DEAD_LETTER' AND dead_lettered_at < $1)",
            &[&before],
        )
        .await;
    assert!(expired > 0);
    let limit = 1000_i64;
    for mode in MODES {
        let stats = explain(
            &fixture,
            mode,
            "source_observation_queue",
            &EXPLAIN_DELETE_QUEUE,
            &[&before, &before, &limit],
        )
        .await;
        assert!(!stats.seq_scan, "{mode}: sequential scan");
        for index in [
            "idx_source_observation_queue_processed_retention",
            "idx_source_observation_queue_dead_letter_retention",
        ] {
            assert!(
                stats.indexes.iter().any(|used| used == index),
                "{mode}: {:?}",
                stats.indexes
            );
        }
        #[expect(clippy::cast_precision_loss, reason = "row counts stay far below 2^52")]
        let bound = (2 * expired) as f64;
        assert!(
            stats.examined <= bound,
            "{mode}: examined {} of {expired}",
            stats.examined
        );
    }
}

fn claim_statement() -> Statement {
    let sql: &'static str = format!(
        "EXPLAIN (ANALYZE, FORMAT JSON) {}",
        CLAIM_OBSERVATIONS.sql()
    )
    .leak();
    Statement::asset(sql)
}

async fn seed_claim_backlog(fixture: &Fixture, active: i32) {
    let proof = community_lease(fixture).await;
    let first = fixture
        .publish(&community_envelope(&proof, &["known"]))
        .await;
    seed_backlog_from(fixture, first, active).await;
}

pub async fn seed_backlog_from(fixture: &Fixture, first: i64, active: i32) {
    fixture
        .execute(
            "INSERT INTO source_observations (
                 provider_id, observation_kind_id, subject_key, observation_key, schema_version, contract_generation,
                 scheduled_for, observed_at, scope_sha256, completeness_id, continuity_id, payload_id,
                 evidence_sha256, provenance_id, fence_epoch, projection_generation
             )
             SELECT provider_id,
                 (SELECT id FROM source_observation_kinds WHERE name = CASE WHEN n <= $2::int / 25 THEN 'shorts_list' ELSE 'video_list' END),
                 'UC_backlog_' || (n % 200), sha256(('backlog-' || n)::bytea), schema_version, contract_generation,
                 scheduled_for - n * INTERVAL '1 minute', observed_at, scope_sha256,
                 completeness_id, continuity_id, payload_id, evidence_sha256,
                 provenance_id, fence_epoch, projection_generation
             FROM source_observations CROSS JOIN generate_series(1, $2::int) AS n
             WHERE id = $1",
            &[&first, &active],
        )
        .await;
    fixture
        .execute(
            "INSERT INTO source_observation_queue (observation_id, available_at, status, processed_at, attempt_count)
             SELECT id, NOW() - INTERVAL '1 hour' + (id % 1000) * INTERVAL '1 second', 'PENDING', NULL, 0
             FROM source_observations WHERE id <> $1",
            &[&first],
        )
        .await;
    fixture.execute("ANALYZE source_observations", &[]).await;
    fixture
        .execute("ANALYZE source_observation_queue", &[])
        .await;
}

async fn expected_heads(fixture: &Fixture) -> Vec<i64> {
    let mut heads: Vec<i64> = fixture
        .admin()
        .await
        .query(
            &Statement::asset(
                "SELECT observation_id
                 FROM (
                     SELECT queue.observation_id, queue.available_at, queue.status,
                            ROW_NUMBER() OVER (
                                PARTITION BY observation.observation_kind_id, observation.subject_key
                                ORDER BY observation.scheduled_for, observation.id
                            ) AS position
                     FROM source_observation_queue AS queue
                     JOIN source_observations AS observation ON observation.id = queue.observation_id
                     WHERE queue.status IN ('PENDING', 'PROCESSING')
                       AND observation.observation_kind_id IN (
                           SELECT id FROM source_observation_kinds WHERE name IN ('video_list', 'shorts_list')
                       )
                 ) AS ranked
                 WHERE position = 1 AND status = 'PENDING' AND available_at <= NOW()
                 ORDER BY available_at, observation_id
                 LIMIT 4",
            ),
            &[],
        )
        .await
        .expect("heads")
        .iter()
        .map(|row| row.get(0))
        .collect();
    heads.sort_unstable();
    heads
}

fn largest_sort_input(node: &Value) -> f64 {
    let sorts = matches!(text(node, "Node Type"), "Sort" | "Incremental Sort");
    children(node).fold(0.0, |largest, child| {
        let rows = if sorts && text(child, "Parent Relationship") == "Outer" {
            child["Actual Rows"].as_f64().expect("sort input rows")
        } else {
            0.0
        };
        largest.max(rows).max(largest_sort_input(child))
    })
}

fn assert_claim_backlog_plan(plan: &Value, active_rows: f64) {
    assert_eq!(
        plan["Actual Rows"].as_f64(),
        Some(4.0),
        "backlog claim must still fill the batch"
    );
    let sorted = largest_sort_input(plan);
    assert!(
        sorted <= 400.0,
        "two list kinds across 200 subjects must not sort the full backlog: {sorted} rows"
    );
    assert!(claim_visits(plan, &["CTE candidates"], false) <= 128.0);
    assert!(claim_visits(plan, &["CTE active_backlog"], false) <= 2.0 * active_rows);
    assert!(claim_visits(plan, &["active_backlog"], false) <= 3.0 * active_rows);
    assert!(
        claim_visits(
            plan,
            &["CTE exhausted_candidates", "CTE replay_expired_candidates"],
            false
        ) <= 128.0
    );
}

#[tokio::test]
async fn claim_candidate_selection_is_bounded_under_active_backlog() {
    let fixture = Fixture::new().await;
    seed_claim_backlog(&fixture, 50_000).await;
    #[expect(clippy::cast_precision_loss, reason = "row counts stay far below 2^52")]
    let active_rows = fixture.count("source_observation_queue").await as f64;
    let kinds = vec!["video_list", "shorts_list"];
    let token = "a".repeat(64);
    let statement = claim_statement();
    for mode in MODES {
        let params: [&(dyn ToSql + Sync); 6] = [
            &kinds,
            &4_i64,
            &"test-plan",
            &token,
            &60_000_i64,
            &MAX_ATTEMPTS,
        ];
        let plan = plan(&fixture, mode, "1s", &statement, &params).await;
        assert_claim_backlog_plan(&plan, active_rows);
    }
    let wanted = expected_heads(&fixture).await;
    let mut options = claim_options(&[ObservationKind::VideoList, ObservationKind::ShortsList]);
    options.limit = 4;
    let batch = fixture
        .repository()
        .claim_batch(&options, deadline())
        .await
        .expect("claim");
    let mut claimed: Vec<i64> = batch
        .claims
        .iter()
        .map(|claim| claim.observation_id)
        .collect();
    claimed.sort_unstable();
    assert_eq!(claimed, wanted);
}

async fn seed_shorts_history(fixture: &Fixture) {
    let proof = community_lease(fixture).await;
    let first = fixture
        .publish(&community_envelope(&proof, &["known"]))
        .await;
    fixture
        .execute(
            "INSERT INTO source_observations (
                 provider_id, observation_kind_id, subject_key, observation_key, schema_version, contract_generation,
                 scheduled_for, observed_at, scope_sha256, completeness_id, continuity_id, payload_id,
                 evidence_sha256, provenance_id, fence_epoch, projection_generation
             )
             SELECT provider_id, (SELECT id FROM source_observation_kinds WHERE name = 'shorts_list'),
                 CASE WHEN n <= 10000 THEN subject_key ELSE 'UC_history_' || n END,
                 sha256(('history-' || n)::bytea), schema_version, contract_generation,
                 scheduled_for - n * INTERVAL '1 minute', observed_at, scope_sha256,
                 completeness_id, continuity_id, payload_id, evidence_sha256,
                 provenance_id, fence_epoch, projection_generation
             FROM source_observations CROSS JOIN generate_series(1, 30000) AS n
             WHERE id = $1",
            &[&first],
        )
        .await;
    fixture
        .execute(
            "INSERT INTO source_observation_queue (observation_id, status, processed_at)
             SELECT id, 'PROCESSED', NOW() FROM source_observations WHERE subject_key = $1 AND id <> $2",
            &[&CHANNEL, &first],
        )
        .await;
    fixture
        .execute(
            "INSERT INTO source_observation_queue (observation_id, available_at)
             SELECT id, NOW() + INTERVAL '1 hour' FROM source_observations WHERE subject_key <> $1 ORDER BY id LIMIT 32",
            &[&CHANNEL],
        )
        .await;
    fixture.execute("ANALYZE source_observations", &[]).await;
    fixture
        .execute("ANALYZE source_observation_queue", &[])
        .await;
}

#[tokio::test]
async fn shorts_claim_work_is_bounded_by_active_queue_not_retained_history() {
    let fixture = Fixture::new().await;
    seed_shorts_history(&fixture).await;
    let kinds = vec!["shorts_list"];
    let token = "a".repeat(64);
    let statement = claim_statement();
    for mode in MODES {
        let params: [&(dyn ToSql + Sync); 6] = [
            &kinds,
            &1_i64,
            &"test-plan",
            &token,
            &60_000_i64,
            &MAX_ATTEMPTS,
        ];
        let plan = plan(&fixture, mode, "30s", &statement, &params).await;
        assert!(
            observation_rows(&plan) <= 128.0,
            "{mode}: {}",
            observation_rows(&plan)
        );
    }
}
