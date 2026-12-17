use hololive_dbtest::refresh_all_live_runtime_state;
use hololive_shared::postgres::{Pool, Querier, Statement};

use super::super::collection::CollectionSample;
use super::collection::state_visits;
use super::review::assert_semantic_equivalence;
use super::support::{database, exec, live_budget};

const PLAN_POPULATION: &str = "INSERT INTO youtube_collection_projection_generations
    (status,row_count,projection_sha256,valid_until,activated_at)
    VALUES ('CURRENT',119,repeat('a',64),now()+interval '1 hour',now());
    INSERT INTO youtube_collection_targets
    (projection_generation,subject_key,observation_kind,priority,poll_interval_ms,enabled)
    SELECT generation,'plan-channel-'||n,'live_snapshot',20,120000,true
    FROM youtube_collection_projection_generations CROSS JOIN generate_series(1,119) n;
    INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,scheduled_start_time,lifecycle_origin)
    SELECT video_id,channel_id,status,title,scheduled_start_time,lifecycle_origin
    FROM (
        SELECT substr(md5('plan-ended-'||n),1,11) AS video_id,'plan-channel-'||(1+n%119) AS channel_id,
               'ENDED' AS status,repeat('e',107) AS title,NULL::timestamptz AS scheduled_start_time,
               'observed' AS lifecycle_origin
        FROM generate_series(1,10000) n
        UNION ALL
        SELECT substr(md5('plan-active-'||n),1,11),'plan-channel-'||(1+n%119),
               CASE WHEN n<=200 THEN 'UPCOMING' ELSE 'LIVE' END,repeat('a',71),now()-interval '2 days',
               CASE WHEN n<=200 THEN 'legacy_unknown' ELSE 'observed' END
        FROM generate_series(1,215) n
    ) population
    ORDER BY md5('session-'||video_id);
    INSERT INTO youtube_live_reconciliation_heads(video_id,status)
    SELECT video_id,status FROM youtube_live_sessions
    WHERE video_id IN (
        SELECT substr(md5('plan-ended-'||n),1,11) FROM generate_series(1,4265) n
        UNION ALL
        SELECT substr(md5('plan-active-'||n),1,11) FROM generate_series(1,209) n WHERE n<=197 OR n>200
    )
    ORDER BY md5('head-'||video_id);
    INSERT INTO youtube_video_availability
    (video_id,channel_id,provider,identity_confirmed,availability,method,unknown_reason,evidence_sha256,
     scheduled_for,effective_at,observed_at,received_at)
    SELECT video_id,channel_id,'youtubejs',false,'UNKNOWN','unknown','identity_missing',repeat('a',64),
           now()-interval '1 day',now()-interval '1 day',now()-interval '1 day',now()-interval '1 day'
    FROM youtube_live_sessions
    WHERE video_id IN (
        SELECT substr(md5('plan-ended-'||n),1,11) FROM generate_series(1,664) n
        UNION ALL
        SELECT substr(md5('plan-active-'||n),1,11) FROM generate_series(1,202) n WHERE n<=91 OR n>200
    )
    ORDER BY md5('availability-'||video_id);
    INSERT INTO youtube_live_pending_ends
    (video_id,channel_id,kind,observation_id,effective_at,received_at,scheduled_for,negative_eligible,scope_covers)
    SELECT substr(md5('plan-ended-'||n),1,11),'plan-channel-'||(1+n%119),'SCOPED_ABSENCE',n,
           now()-interval '3 days',now()-interval '3 days',now()-interval '3 days',true,true
    FROM generate_series(1,1169) n ORDER BY md5('pending-'||n);
    INSERT INTO youtube_live_review_receipts
    (receipt_id,video_id,snapshot_sha256,original_snapshot,evidence_refs,disposition,operator_id,reason)
    SELECT md5('plan-active-'||n)::uuid,substr(md5('plan-active-'||n),1,11),
           snapshot.snapshot_sha256,snapshot.original_snapshot,
           snapshot.evidence_refs,'closed_unresolved','test-operator','집합 검토 계획'
    FROM generate_series(1,53) n
    CROSS JOIN LATERAL youtube_live_review_snapshot(substr(md5('plan-active-'||n),1,11)) snapshot;
    UPDATE youtube_live_sessions SET title='검토 뒤 변경' WHERE video_id=substr(md5('plan-active-1'),1,11);
    ANALYZE youtube_collection_projection_generations;
    ANALYZE youtube_collection_targets;
    ANALYZE youtube_collection_job_leases;
    ANALYZE youtube_live_sessions;
    ANALYZE youtube_live_reconciliation_heads;
    ANALYZE youtube_live_pending_ends;
    ANALYZE youtube_video_availability;
    ANALYZE youtube_live_review_receipts;
    ANALYZE youtube_live_review_receipt_facts";

const OBSERVABILITY: &str = include_str!("../queries/collection_target_observability.sql");
const LIVE_CHECK_VIDEOS: &str = include_str!("../queries/live_check_videos.sql");

const MEMBERSHIP_ORACLE: Statement = Statement::asset(
    "SELECT session.video_id FROM youtube_live_sessions session
    WHERE session.channel_id=ANY($1::text[]) AND (
        session.status='LIVE' OR (session.status='UPCOMING'
            AND (session.scheduled_start_time<statement_timestamp()
                 OR (session.lifecycle_origin='legacy_unknown' AND session.scheduled_start_time IS NULL))
            AND NOT EXISTS (
                SELECT 1 FROM youtube_live_review_snapshot(session.video_id) current
                JOIN youtube_live_review_receipt_facts receipt ON receipt.video_id=session.video_id
                    AND receipt.facts=youtube_live_review_semantic_facts(current.original_snapshot)
                WHERE current.reviewable)))
    ORDER BY session.video_id COLLATE \"C\"",
);

struct Plans {
    observability: String,
    live_check: String,
}

fn plans(channels: &[String]) -> Plans {
    let budget = live_budget().as_millis();
    let literals: Vec<String> = channels
        .iter()
        .map(|channel| format!("'{channel}'"))
        .collect();
    Plans {
        observability: format!("EXECUTE review_observability({budget})"),
        live_check: format!(
            "EXECUTE review_live_check(ARRAY[{}],1000)",
            literals.join(",")
        ),
    }
}

async fn prepare(querier: &impl Querier, mode: &str) {
    let statements = format!(
        "SET LOCAL plan_cache_mode = {mode};
        PREPARE review_observability(bigint) AS {OBSERVABILITY};
        PREPARE review_live_check(text[],bigint) AS {LIVE_CHECK_VIDEOS}"
    );
    querier
        .batch_execute(&statements)
        .await
        .expect("prepare review plans");
}

async fn assert_plan_blocks(querier: &impl Querier, query: &str, maximum: i64) {
    let explain = format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {query}");
    let raw: serde_json::Value = querier
        .query_one_unprepared(&explain)
        .await
        .expect("explain")
        .get(0);
    let plans = raw.as_array().expect("plan array");
    assert_eq!(plans.len(), 1, "{raw}");
    let root = &plans[0]["Plan"];
    let block = |name: &str| root[name].as_i64().expect("block count");
    let blocks = block("Shared Hit Blocks") + block("Shared Read Blocks");
    assert!(
        blocks <= maximum,
        "{query}: shared hit+read blocks={blocks} > {maximum}\n{raw}"
    );
    assert!(
        state_visits(root) < 10_000.0,
        "ended history must not be scanned: {raw}"
    );
}

async fn assert_observability(querier: &impl Querier, query: &str) {
    let rows = querier
        .query(&Statement::asset(query.to_owned().leak()), &[])
        .await
        .expect("observability");
    assert_eq!(rows.len(), 6);
    for row in &rows {
        let live = CollectionSample::decode(row).expect("sample").live;
        let summary = [
            live.records.retained_total,
            live.states[1],
            live.states[0],
            live.records.closed_unresolved,
            live.states[2],
            live.state_mismatch,
        ];
        assert_eq!(summary, [215, 197, 9, 52, 9, 6]);
    }
}

async fn assert_membership(querier: &impl Querier, query: &str, channels: &[String]) {
    let ids = |rows: Vec<hololive_shared::postgres::Row>| -> Vec<String> {
        rows.iter().map(|row| row.get(0)).collect()
    };
    let actual = ids(querier
        .query(&Statement::asset(query.to_owned().leak()), &[])
        .await
        .expect("live check"));
    let want = ids(querier
        .query(&MEMBERSHIP_ORACLE, &[&channels])
        .await
        .expect("oracle"));
    assert_eq!(want.len(), 163);
    assert_eq!(actual, want);
}

async fn assert_prepared(querier: &impl Querier, channels: &[String]) {
    let plans = plans(channels);
    assert_plan_blocks(querier, &plans.observability, 450).await;
    assert_plan_blocks(querier, &plans.live_check, 280).await;
    assert_observability(querier, &plans.observability).await;
    assert_membership(querier, &plans.live_check, channels).await;
    assert_semantic_equivalence(querier, channels, 52).await;
}

async fn assert_mode(admin: &Pool, mode: &str, channels: &[String]) {
    let mut lease = admin.acquire().await.expect("admin");
    let tx = lease.transaction().await.expect("tx");
    prepare(&tx, mode).await;
    assert_prepared(&tx, channels).await;
    tx.batch_execute("DEALLOCATE review_observability; DEALLOCATE review_live_check")
        .await
        .expect("deallocate");
    tx.rollback().await.expect("rollback");
}

#[tokio::test]
async fn live_review_queries_have_bounded_plans() {
    let (db, _pool) = database().await;
    exec(db.pool(), PLAN_POPULATION).await;
    refresh_all_live_runtime_state(db.pool()).await;
    let channels: Vec<String> = (1..=119).map(|n| format!("plan-channel-{n}")).collect();
    for mode in ["force_custom_plan", "force_generic_plan"] {
        assert_mode(db.pool(), mode, &channels).await;
    }
}
