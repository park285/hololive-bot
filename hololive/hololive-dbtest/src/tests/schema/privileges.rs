use std::collections::BTreeMap;

use hololive_db::postgres::{Lease, Querier, SqlState, Statement};

use super::{lease, rejected};
use crate::{TestDatabase, apply_migrations};

const WORKER: &str = "hololive_alarm_worker";
const RUNTIME: &str = "hololive_runtime";
const SCRAPER: &str = "hololive_scraper";
const WORKER_TABLES: [(&str, &str); 33] = [
    ("public.alarm_dispatch_closeout_receipts", "r"),
    ("public.alarm_dispatch_deliveries", "arwd"),
    ("public.alarm_dispatch_event_collisions", "arw"),
    ("public.alarm_dispatch_events", "arwd"),
    ("public.alarm_dispatch_send_units", "arwd"),
    ("public.alarm_room_display_names", "arwd"),
    ("public.alarm_upcoming_candidates", "arwd"),
    ("public.alarms", "arwd"),
    ("public.event_grade_borders", "ard"),
    ("public.event_grade_catalogs", "arw"),
    ("public.event_grade_chapters", "arw"),
    ("public.event_grade_collection_leases", "r"),
    ("public.event_grade_consumer_offsets", "rw"),
    ("public.event_grade_observations", "r"),
    ("public.event_grade_regions", "r"),
    ("public.event_grade_requests", "arw"),
    ("public.kakao_room_delivery_pauses", "ar"),
    ("public.kakao_rooms", "arw"),
    ("public.members", "r"),
    ("public.message_strings", "r"),
    ("public.notification_templates", "r"),
    ("public.x_space_session", "rw"),
    ("public.x_space_starts", "ard"),
    ("public.youtube_confirmed_collabs", "r"),
    ("public.youtube_community_shorts_alarm_states", "arw"),
    ("public.youtube_content_alarm_tracking", "rw"),
    ("public.youtube_live_sessions", "r"),
    ("public.youtube_notification_delivery", "arw"),
    ("public.youtube_notification_delivery_ledger", "arwd"),
    ("public.youtube_notification_delivery_telemetry", "arwd"),
    ("public.youtube_notification_outbox", "rwd"),
    ("public.youtube_notification_send_request", "arwd"),
    ("public.youtube_schedule_items", "r"),
];
const WORKER_SEQUENCES: [(&str, &str); 8] = [
    ("public.alarm_dispatch_deliveries_id_seq", "U"),
    ("public.alarm_dispatch_event_collisions_id_seq", "U"),
    ("public.alarm_dispatch_events_id_seq", "U"),
    ("public.alarm_dispatch_send_units_id_seq", "U"),
    ("public.alarms_id_seq", "U"),
    ("public.event_grade_requests_id_seq", "U"),
    ("public.youtube_notification_delivery_id_seq", "U"),
    ("public.youtube_notification_delivery_telemetry_id_seq", "U"),
];
const TABLE_ACL: Statement = Statement::asset(
    "SELECT format('%I.%I', namespace.nspname, relation.relname),
        concat_ws('',
            CASE WHEN has_table_privilege($1, relation.oid, 'INSERT') THEN 'a' END,
            CASE WHEN has_table_privilege($1, relation.oid, 'SELECT') THEN 'r' END,
            CASE WHEN has_table_privilege($1, relation.oid, 'UPDATE') THEN 'w' END,
            CASE WHEN has_table_privilege($1, relation.oid, 'DELETE') THEN 'd' END,
            CASE WHEN has_table_privilege($1, relation.oid, 'TRUNCATE') THEN 'D' END,
            CASE WHEN has_table_privilege($1, relation.oid, 'REFERENCES') THEN 'x' END,
            CASE WHEN has_table_privilege($1, relation.oid, 'TRIGGER') THEN 't' END,
            CASE WHEN has_table_privilege($1, relation.oid, 'MAINTAIN') THEN 'm' END)
     FROM pg_class AS relation JOIN pg_namespace AS namespace ON namespace.oid = relation.relnamespace
     WHERE namespace.nspname = 'public' AND relation.relkind IN ('r', 'p', 'v', 'm', 'f')",
);
const SEQUENCE_ACL: Statement = Statement::asset(
    "SELECT format('%I.%I', namespace.nspname, relation.relname),
        concat_ws('',
            CASE WHEN has_sequence_privilege($1, relation.oid, 'USAGE') THEN 'U' END,
            CASE WHEN has_sequence_privilege($1, relation.oid, 'SELECT') THEN 'r' END,
            CASE WHEN has_sequence_privilege($1, relation.oid, 'UPDATE') THEN 'w' END)
     FROM pg_class AS relation JOIN pg_namespace AS namespace ON namespace.oid = relation.relnamespace
     WHERE namespace.nspname = 'public' AND relation.relkind = 'S'",
);
const SCHEMA_ACCESS: Statement = Statement::asset(
    "SELECT has_schema_privilege($1, 'public', 'USAGE'), has_schema_privilege($1, 'public', 'CREATE')",
);
const PRIVILEGED_FUNCTIONS: Statement = Statement::asset(
    "SELECT count(*) FROM pg_proc AS proc JOIN pg_namespace AS nsp ON nsp.oid = proc.pronamespace
     WHERE nsp.nspname = 'public' AND has_function_privilege($1, proc.oid, 'EXECUTE')
       AND (proc.prosecdef OR has_function_privilege('public', proc.oid, 'EXECUTE') IS NOT TRUE)",
);
const FUTURE_PROBE: Statement =
    Statement::asset("CREATE TABLE alarm_worker_future_acl_probe(id bigserial PRIMARY KEY)");
const FUTURE_ACCESS: Statement = Statement::asset(
    "SELECT has_table_privilege($1, 'public.alarm_worker_future_acl_probe', 'SELECT,INSERT,UPDATE,DELETE'),
        has_sequence_privilege($1, 'public.alarm_worker_future_acl_probe_id_seq', 'USAGE,SELECT')",
);
const BROAD_DEFAULTS: &str = "ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT ALL ON TABLES TO hololive_runtime, hololive_scraper;
    ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT ALL ON SEQUENCES TO hololive_runtime, hololive_scraper;
    ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT ALL ON FUNCTIONS TO hololive_runtime, hololive_scraper";
const UNRELATED_PROBE: Statement =
    Statement::asset("CREATE TABLE unrelated_payload_acl_probe (id bigint)");
const UNRELATED_INSERT: Statement =
    Statement::asset("SELECT has_table_privilege($1, 'unrelated_payload_acl_probe', 'INSERT')");
const PAYLOAD_DENIALS: [(&str, &str); 8] = [
    (
        RUNTIME,
        "INSERT INTO source_observation_payloads (observation_kind, schema_version, canonical_profile, payload_sha256, payload) SELECT 'community_page', 1, 'source-observation-canonical-json-v1', sha256('{}'::bytea), '{}'::jsonb WHERE false",
    ),
    (
        RUNTIME,
        "UPDATE source_observation_payloads SET payload = payload WHERE false",
    ),
    (
        RUNTIME,
        "DELETE FROM source_observation_payloads WHERE false",
    ),
    (
        RUNTIME,
        "UPDATE source_observation_payload_gc_state SET cursor_id = 0 WHERE false",
    ),
    (
        RUNTIME,
        "SELECT nextval('source_observation_payloads_id_seq')",
    ),
    (
        SCRAPER,
        "UPDATE source_observation_payloads SET payload = payload WHERE false",
    ),
    (
        SCRAPER,
        "DELETE FROM source_observation_payloads WHERE false",
    ),
    (
        SCRAPER,
        "SELECT count(*) FROM source_observation_payload_gc_state",
    ),
];
const PUBLISH_PAYLOAD: &str = "SET LOCAL ROLE hololive_scraper;
    INSERT INTO source_observation_payloads (observation_kind, schema_version, canonical_profile, payload_sha256, payload, created_at)
    VALUES ('community_page', 1, 'source-observation-canonical-json-v1', sha256('{}'::bytea), '{}', now() - interval '2 hours')";
const COLLECT_PAYLOADS: Statement = Statement::asset(
    "SELECT delete_source_observation_payload_batch(now() - interval '1 hour', 1000)",
);
const REFRESH_ACCESS: Statement = Statement::asset(
    "SELECT has_table_privilege($1, 'youtube_live_runtime_state', 'INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER'),
        has_function_privilege($1, 'refresh_youtube_live_runtime_state(text[])', 'EXECUTE'),
        has_function_privilege($1, 'lock_youtube_live_runtime_state_shared()', 'EXECUTE')",
);
const MONITOR_DEPENDENCIES: Statement = Statement::asset(
    "SELECT has_function_privilege('pg_monitor', 'record_youtube_live_review(uuid,text,text,text,text)', 'EXECUTE')
        AND has_function_privilege('pg_monitor', 'refresh_youtube_live_runtime_state(text[])', 'EXECUTE')
        AND has_function_privilege('pg_monitor', 'lock_youtube_live_runtime_state()', 'EXECUTE')",
);
const RUNTIME_REFRESH: &str = "SET LOCAL ROLE hololive_runtime;
    SELECT lock_youtube_live_runtime_state_shared();
    INSERT INTO youtube_live_sessions(video_id, channel_id, status, lifecycle_origin)
    VALUES ('runtime-role', 'runtime-channel', 'LIVE', 'observed');
    SELECT refresh_youtube_live_runtime_state(ARRAY['runtime-role']);
    RESET ROLE";
const RUNTIME_VISIBLE: Statement = Statement::asset(
    "SELECT session_status = 'LIVE' FROM youtube_live_runtime_state WHERE video_id = 'runtime-role'",
);
const RECORDER_ACCESS: Statement = Statement::asset(
    "SELECT has_function_privilege($1, 'record_youtube_live_review(uuid,text,text,text,text)', 'EXECUTE')",
);
const SCRAPER_RECORD: &str = "SET LOCAL ROLE hololive_scraper;
    SELECT record_youtube_live_review('50000000-0000-0000-0000-000000000002'::uuid, 'none', repeat('0', 64), 'restricted-recorder', '별도 역할 검토')";
const RETENTION_ACCESS: Statement = Statement::asset(
    "SELECT has_function_privilege($1, 'delete_source_observation_retention_window(text[],timestamptz[],integer)', 'EXECUTE'),
        has_function_privilege($1, 'delete_source_observation_retention_batch(text[],timestamptz[],integer)', 'EXECUTE')",
);
const RUNTIME_RETENTION: Statement = Statement::asset(
    "SELECT traversal_completed FROM delete_source_observation_retention_window(
        ARRAY['community_page']::text[], ARRAY[clock_timestamp()]::timestamptz[], 1)",
);

async fn acl(lease: &Lease, statement: &Statement, role: &str) -> BTreeMap<String, String> {
    lease
        .query(statement, &[&role])
        .await
        .expect("privilege listing")
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .filter(|(_, granted): &(String, String)| !granted.is_empty())
        .collect()
}

fn expected(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(name, granted)| ((*name).to_owned(), (*granted).to_owned()))
        .collect()
}

async fn flags(lease: &Lease, statement: &Statement, role: &str) -> (bool, bool) {
    let row = lease
        .query_one(statement, &[&role])
        .await
        .expect("privilege flags");
    (row.get(0), row.get(1))
}

async fn blank_with(defaults: &str) -> TestDatabase {
    let database = TestDatabase::blank().await;
    if !defaults.is_empty() {
        lease(&database)
            .await
            .batch_execute(defaults)
            .await
            .expect("default privileges");
    }
    apply_migrations(database.pool())
        .await
        .expect("apply migrations");
    database
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_alarm_worker_role_holds_only_its_listed_privileges() {
    let database = blank_with("").await;
    let lease = lease(&database).await;
    assert_eq!(flags(&lease, &SCHEMA_ACCESS, WORKER).await, (true, false));
    assert_eq!(
        acl(&lease, &TABLE_ACL, WORKER).await,
        expected(&WORKER_TABLES)
    );
    assert_eq!(
        acl(&lease, &SEQUENCE_ACL, WORKER).await,
        expected(&WORKER_SEQUENCES)
    );
    let privileged: i64 = lease
        .query_one(&PRIVILEGED_FUNCTIONS, &[&WORKER])
        .await
        .expect("function privileges")
        .get(0);
    assert_eq!(privileged, 0, "SECURITY DEFINER or non-PUBLIC functions");
    lease
        .execute(&FUTURE_PROBE, &[])
        .await
        .expect("future probe");
    assert_eq!(flags(&lease, &FUTURE_ACCESS, WORKER).await, (false, false));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn payload_storage_privileges_override_a_broad_default_acl() {
    let database = blank_with(BROAD_DEFAULTS).await;
    let mut lease = lease(&database).await;
    lease
        .execute(&UNRELATED_PROBE, &[])
        .await
        .expect("unrelated probe");
    for role in [RUNTIME, SCRAPER] {
        let granted: bool = lease
            .query_one(&UNRELATED_INSERT, &[&role])
            .await
            .expect("unrelated privilege")
            .get(0);
        assert!(granted, "{role} keeps its default ACL on unrelated tables");
    }
    for (role, sql) in PAYLOAD_DENIALS {
        let tx = lease.transaction().await.expect("begin");
        let result = tx
            .batch_execute(&format!("SET LOCAL ROLE {role}; {sql}"))
            .await;
        rejected(result, &SqlState::INSUFFICIENT_PRIVILEGE, sql);
        tx.rollback().await.expect("rollback");
    }
    lease
        .batch_execute(&format!("BEGIN; {PUBLISH_PAYLOAD}; COMMIT"))
        .await
        .expect("publish payload");
    let tx = lease.transaction().await.expect("begin");
    tx.batch_execute("SET LOCAL ROLE hololive_runtime")
        .await
        .expect("runtime role");
    let removed: i64 = tx
        .query_one(&COLLECT_PAYLOADS, &[])
        .await
        .expect("payload gc")
        .get(0);
    assert_eq!(removed, 1);
    tx.commit().await.expect("commit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_runtime_role_refreshes_live_runtime_state() {
    let database = blank_with(
        "ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT EXECUTE ON FUNCTIONS TO hololive_runtime, hololive_scraper, pg_monitor",
    )
    .await;
    let mut lease = lease(&database).await;
    let monitor: bool = lease
        .query_one(&MONITOR_DEPENDENCIES, &[])
        .await
        .expect("monitor dependencies")
        .get(0);
    assert!(
        monitor,
        "unrelated default function grants survive the baseline"
    );
    for role in [RUNTIME, SCRAPER] {
        let row = lease
            .query_one(&REFRESH_ACCESS, &[&role])
            .await
            .expect("refresh access");
        let (write, refresh, shared): (bool, bool, bool) = (row.get(0), row.get(1), row.get(2));
        assert!(!write, "{role} writes runtime state directly");
        assert_eq!(
            (refresh, shared),
            (role == RUNTIME, role == RUNTIME),
            "{role}"
        );
    }
    let tx = lease.transaction().await.expect("begin");
    tx.batch_execute(RUNTIME_REFRESH)
        .await
        .expect("runtime refresh");
    let visible: bool = tx
        .query_one(&RUNTIME_VISIBLE, &[])
        .await
        .expect("runtime state")
        .get(0);
    assert!(visible);
    tx.rollback().await.expect("rollback");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_reviews_are_recorded_only_by_operator_granted_roles() {
    let database = TestDatabase::new().await;
    let mut lease = lease(&database).await;
    for (role, want) in [(RUNTIME, false), (SCRAPER, false)] {
        let granted: bool = lease
            .query_one(&RECORDER_ACCESS, &[&role])
            .await
            .expect("recorder access")
            .get(0);
        assert_eq!(granted, want, "{role}");
    }
    let tx = lease.transaction().await.expect("begin");
    rejected(
        tx.batch_execute(SCRAPER_RECORD).await,
        &SqlState::INSUFFICIENT_PRIVILEGE,
        "scraper records a live review",
    );
    tx.rollback().await.expect("rollback");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_runtime_role_runs_source_retention() {
    let database = blank_with("").await;
    let mut lease = lease(&database).await;
    for (role, want) in [(RUNTIME, true), (SCRAPER, false)] {
        assert_eq!(
            flags(&lease, &RETENTION_ACCESS, role).await,
            (want, want),
            "{role}"
        );
    }
    let tx = lease.transaction().await.expect("begin");
    tx.batch_execute("SET LOCAL ROLE hololive_runtime")
        .await
        .expect("runtime role");
    let completed: bool = tx
        .query_one(&RUNTIME_RETENTION, &[])
        .await
        .expect("retention window")
        .get(0);
    assert!(completed);
    tx.rollback().await.expect("rollback");
}
