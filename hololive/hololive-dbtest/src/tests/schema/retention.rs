use std::time::Duration;

use hololive_shared::postgres::{Lease, Querier, SqlState, Statement};

use super::{finalize_live_session, lease, rejected};
use crate::{TestDatabase, apply_migrations};

const KEYS: [&str; 12] = [
    "queue",
    "head",
    "current",
    "staging",
    "leased",
    "older",
    "live",
    "upcoming",
    "pending-live",
    "pending-upcoming",
    "ended",
    "eligible",
];
const ELIGIBLE: [&str; 3] = ["older", "ended", "eligible"];
const INSERT_OBSERVATION: Statement = Statement::asset(
    "WITH payload AS (
        INSERT INTO source_observation_payloads (observation_kind, schema_version, canonical_profile, payload_sha256, payload)
        VALUES ('community_page', 1, 'source-observation-canonical-json-v1', decode(repeat('b', 64), 'hex'), '{}')
        ON CONFLICT (observation_kind, schema_version, canonical_profile, payload_sha256) DO UPDATE SET payload = EXCLUDED.payload
        RETURNING id
    ) INSERT INTO source_observations (provider_id, observation_kind_id, subject_key, observation_key, schema_version,
        contract_generation, scheduled_for, observed_at, received_at, scope_sha256, completeness_id, continuity_id,
        payload_id, evidence_sha256, provenance_id, fence_epoch, projection_generation)
    SELECT (SELECT id FROM source_observation_providers WHERE name = 'youtubejs'),
        (SELECT id FROM source_observation_kinds WHERE name = 'community_page'), $1, sha256(convert_to($1, 'UTF8')), 1, 1,
        '2026-08-01T00:00:00Z', '2026-08-01T00:00:00Z', '2026-08-01T00:00:00Z', decode(repeat('a', 64), 'hex'),
        (SELECT id FROM source_observation_completeness_values WHERE name = 'COMPLETE'),
        (SELECT id FROM source_observation_continuity_values WHERE name = 'CONTIGUOUS'), payload.id,
        decode(repeat('c', 64), 'hex'), source_observation_provenance_id($1, 'dbtest', 'community_page'), 1, 1
    FROM payload RETURNING id",
);
const PROTECTIONS: &str = "INSERT INTO source_observation_queue (observation_id)
        SELECT id FROM source_observations WHERE subject_key = 'queue';
    INSERT INTO youtube_live_pending_ends
        (video_id, channel_id, kind, observation_id, effective_at, received_at, scheduled_for, negative_eligible, scope_covers)
    SELECT 'set-head', 'UC_set', 'EXPLICIT_END', id, observed_at, received_at, scheduled_for, true, true
    FROM source_observations WHERE subject_key = 'head';
    INSERT INTO youtube_live_reconciliation_heads (video_id, status, end_candidate_kind, end_candidate_observation_id, next_end_check_at)
    SELECT 'set-head', 'LIVE', 'EXPLICIT_END', id, received_at FROM source_observations WHERE subject_key = 'head';
    INSERT INTO youtube_collection_projection_generations
        (generation, status, row_count, projection_sha256, valid_until, activated_at) OVERRIDING SYSTEM VALUE
    VALUES (9001, 'CURRENT', 0, repeat('a', 64), now(), now()),
           (9002, 'STAGING', 0, repeat('b', 64), now(), NULL),
           (9003, 'RETIRED', 0, repeat('c', 64), now(), now());
    UPDATE source_observations SET projection_generation = CASE subject_key
        WHEN 'current' THEN 9001 WHEN 'staging' THEN 9002 ELSE 9003 END;
    INSERT INTO youtube_collection_job_leases (job_key, provider, job_class, collection_job_kind, subject_key,
        projection_generation, poll_interval_ms, slot_state, scheduled_for, next_due_at, owner_instance, lease_expires_at)
    VALUES ('leased', 'youtubejs', 'SUBJECT', 'community_collect', 'leased', 9003, 120000,
        'ACTIVE', now(), now(), 'collector', now() + interval '1 minute');
    INSERT INTO youtube_live_sessions (video_id, channel_id, status, lifecycle_origin)
    VALUES ('set-live', 'UC_set', 'LIVE', 'observed'), ('set-upcoming', 'UC_set', 'UPCOMING', 'metadata_only'),
           ('set-pending-live', 'UC_set', 'LIVE', 'observed'), ('set-pending-upcoming', 'UC_set', 'UPCOMING', 'metadata_only'),
           ('set-ended', 'UC_set', 'ENDED', 'observed');
    INSERT INTO youtube_live_pending_ends
        (video_id, channel_id, kind, observation_id, effective_at, received_at, scheduled_for, negative_eligible, scope_covers)
    SELECT 'set-' || subject_key, 'UC_set', 'EXPLICIT_END', id, observed_at, received_at, scheduled_for, true, true
    FROM source_observations WHERE subject_key IN ('pending-live', 'pending-upcoming', 'ended')";
const BOUNDED: &str = "WITH payload AS (
        INSERT INTO source_observation_payloads (observation_kind, schema_version, canonical_profile, payload_sha256, payload)
        VALUES ('community_page', 1, 'source-observation-canonical-json-v1', decode(repeat('b', 64), 'hex'), '{}') RETURNING id
    ) INSERT INTO source_observations (provider_id, observation_kind_id, subject_key, observation_key, schema_version,
        contract_generation, scheduled_for, observed_at, received_at, scope_sha256, completeness_id, continuity_id, payload_id,
        evidence_sha256, provenance_id, fence_epoch, projection_generation)
    SELECT (SELECT id FROM source_observation_providers WHERE name = 'youtubejs'),
        (SELECT id FROM source_observation_kinds WHERE name = 'community_page'), 'bounded-' || s, sha256(('bounded-' || s)::bytea),
        1, 1, '2026-08-01T00:00:00Z', '2026-08-01T00:00:00Z', '2026-08-01T00:00:00Z'::timestamptz + s * interval '1 microsecond',
        decode(repeat('a', 64), 'hex'), (SELECT id FROM source_observation_completeness_values WHERE name = 'COMPLETE'),
        (SELECT id FROM source_observation_continuity_values WHERE name = 'CONTIGUOUS'), payload.id, decode(repeat('c', 64), 'hex'),
        source_observation_provenance_id('bounded-' || s, 'dbtest', 'community_page'), 1, 1
    FROM payload CROSS JOIN generate_series(1, 1002) AS s;
    INSERT INTO source_observation_queue (observation_id) SELECT id FROM source_observations ORDER BY received_at, id LIMIT 1";
const PROTECTED_SET: Statement = Statement::asset(
    "SELECT coalesce(array_agg(id ORDER BY id), '{}') FROM source_observation_retention_protected_ids($1)",
);
const PROTECTED_SCALAR: Statement = Statement::asset(
    "SELECT array_agg(id ORDER BY id) FROM source_observations WHERE source_observation_retention_protected(id)",
);
const DUPLICATED: Statement = Statement::asset(
    "SELECT array_agg(id) FROM source_observation_retention_protected_ids(ARRAY[$1::bigint, $1::bigint, NULL, 0])",
);
const EMPTY: Statement = Statement::asset(
    "SELECT (SELECT count(*) FROM source_observation_retention_protected_ids(NULL::bigint[])),
        source_observation_retention_protected(NULL::bigint)",
);
const WINDOW: Statement = Statement::asset(
    "SELECT coalesce(deleted_ids, '{}'), passed::bigint, traversal_completed
     FROM delete_source_observation_retention_window(ARRAY['community_page']::text[], ARRAY['2026-08-01T01:00:00Z'::timestamptz], $1)",
);
const SURVIVORS: Statement =
    Statement::asset("SELECT count(*) FROM source_observations WHERE id = ANY($1)");
const ALL: Statement = Statement::asset("SELECT count(*) FROM source_observations");
const HOLD_FIRST_THOUSAND: &str =
    "SELECT id FROM source_observations ORDER BY received_at, id LIMIT 1000 FOR UPDATE";
const RUNTIME_PROTECTED: &str =
    "SET LOCAL ROLE hololive_runtime; SELECT source_observation_retention_protected(0)";
const SCRAPER_PROTECTED: &str =
    "SET LOCAL ROLE hololive_scraper; SELECT source_observation_retention_protected(0)";

async fn window(lease: &Lease, limit: i32) -> (Vec<i64>, i64, bool) {
    let row = lease
        .query_one(&WINDOW, &[&limit])
        .await
        .expect("retention window");
    (row.get(0), row.get(1), row.get(2))
}

async fn seed_protections(lease: &Lease) -> (Vec<i64>, Vec<i64>, Vec<i64>) {
    let mut ids = Vec::new();
    for key in KEYS {
        ids.push(
            lease
                .query_one(&INSERT_OBSERVATION, &[&key])
                .await
                .expect(key)
                .get::<_, i64>(0),
        );
    }
    lease.batch_execute(PROTECTIONS).await.expect("protections");
    for (id, key) in ids.iter().zip(KEYS) {
        match key {
            "older" => finalize_live_session(lease, *id, "set-live").await,
            "live" | "upcoming" | "ended" => {
                finalize_live_session(lease, *id, &format!("set-{key}")).await;
            }
            _ => {}
        }
    }
    let (eligible, protected): (Vec<_>, Vec<_>) = ids
        .iter()
        .zip(KEYS)
        .partition(|(_, key)| ELIGIBLE.contains(key));
    let first = |pairs: Vec<(&i64, &str)>| pairs.into_iter().map(|(id, _)| *id).collect();
    (ids.clone(), first(protected), first(eligible))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_protected_set_matches_the_scalar_check_and_deletion() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    let (ids, protected_ids, eligible) = seed_protections(&lease).await;
    let set: Vec<i64> = lease
        .query_one(&PROTECTED_SET, &[&ids])
        .await
        .expect("protected set")
        .get(0);
    let scalar: Vec<i64> = lease
        .query_one(&PROTECTED_SCALAR, &[])
        .await
        .expect("scalar")
        .get(0);
    assert_eq!(
        set, protected_ids,
        "each protection rule keeps its own source"
    );
    assert_eq!(scalar, protected_ids);
    let duplicated: Vec<i64> = lease
        .query_one(&DUPLICATED, &[&protected_ids[0]])
        .await
        .expect("duplicates")
        .get(0);
    assert_eq!(duplicated, protected_ids[..1]);
    let empty = lease.query_one(&EMPTY, &[]).await.expect("empty input");
    assert_eq!(
        (empty.get::<_, i64>(0), empty.get::<_, bool>(1)),
        (0, false)
    );
    let (mut deleted, passed, completed) = window(&lease, 1000).await;
    deleted.sort_unstable();
    assert_eq!((deleted, passed, completed), (eligible, 12, true));
    let survivors: i64 = lease
        .query_one(&SURVIVORS, &[&protected_ids])
        .await
        .expect("survivors")
        .get(0);
    assert_eq!(usize::try_from(survivors).ok(), Some(protected_ids.len()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retention_windows_skip_locked_rows_and_advance_their_cursor() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    lease.batch_execute(BOUNDED).await.expect("bounded rows");
    let mut holder = database.pool().acquire().await.expect("holder lease");
    let held = holder.transaction().await.expect("begin holder");
    held.batch_execute(HOLD_FIRST_THOUSAND)
        .await
        .expect("hold rows");
    let skipped = tokio::time::timeout(Duration::from_secs(5), window(&lease, 1))
        .await
        .expect("retention must not wait for row locks");
    assert_eq!(skipped, (Vec::new(), 1000, false));
    assert_eq!(window(&lease, 1).await.1, 1);
    let (deleted, passed, completed) = window(&lease, 1).await;
    assert_eq!((deleted.len(), passed, completed), (1, 1, true));
    held.rollback().await.expect("release rows");
    let (deleted, passed, completed) = window(&lease, 1000).await;
    assert_eq!((deleted.len(), passed, completed), (999, 1000, true));
    let left: i64 = lease.query_one(&ALL, &[]).await.expect("remaining").get(0);
    assert_eq!(left, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_runtime_role_checks_retention_protection() {
    let database = TestDatabase::blank().await;
    apply_migrations(database.pool())
        .await
        .expect("apply migrations");
    let mut lease = lease(&database).await;
    let tx = lease.transaction().await.expect("begin");
    tx.batch_execute(RUNTIME_PROTECTED)
        .await
        .expect("runtime checks protection");
    tx.rollback().await.expect("rollback");
    let tx = lease.transaction().await.expect("begin");
    rejected(
        tx.batch_execute(SCRAPER_PROTECTED).await,
        &SqlState::INSUFFICIENT_PRIVILEGE,
        "scraper",
    );
    tx.rollback().await.expect("rollback");
}
