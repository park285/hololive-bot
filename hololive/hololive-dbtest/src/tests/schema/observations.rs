use hololive_shared::postgres::{Querier, SqlState, Statement};

use super::{lease, rejected, violates};
use crate::TestDatabase;

const FINALIZATION_ROWS: &str = "INSERT INTO youtube_live_sessions (video_id, channel_id, status, started_at, ended_at, lifecycle_origin)
    SELECT 'tf-' || n, 'UC_tf', 'ENDED', now() - interval '3 hours', now() - interval '1 hour', 'observed'
    FROM generate_series(1, 4) AS n;
    INSERT INTO youtube_live_time_finalizations (video_id, queue, outcome, reason, attempts, next_attempt_at, completed_at) VALUES
    ('tf-1', 'backlog', 'pending', NULL, 0, NULL, NULL),
    ('tf-2', 'new', 'pending', 'identity_missing', 1, now(), NULL),
    ('tf-3', 'new', 'finalized', NULL, 0, NULL, now()),
    ('tf-4', 'backlog', 'exhausted', 'identity_missing', 4, NULL, now())";
const TIMES_SOURCE: Statement = Statement::asset(
    "SELECT session.times_source, constraint_row.convalidated
     FROM youtube_live_sessions AS session, pg_constraint AS constraint_row
     WHERE session.video_id = 'tf-1' AND constraint_row.conname = 'chk_youtube_live_sessions_times_source_vocab'",
);
const FINALIZATION_REFUSALS: [&str; 10] = [
    "UPDATE youtube_live_sessions SET times_source = 'guessed' WHERE video_id = 'tf-1'",
    "UPDATE youtube_live_time_finalizations SET next_attempt_at = NULL WHERE video_id = 'tf-2'",
    "UPDATE youtube_live_time_finalizations SET attempts = 1 WHERE video_id = 'tf-1'",
    "UPDATE youtube_live_time_finalizations SET completed_at = now() WHERE video_id = 'tf-2'",
    "UPDATE youtube_live_time_finalizations SET reason = 'start_mismatch' WHERE video_id = 'tf-3'",
    "UPDATE youtube_live_time_finalizations SET reason = NULL WHERE video_id = 'tf-4'",
    "UPDATE youtube_live_time_finalizations SET attempts = 5 WHERE video_id = 'tf-4'",
    "UPDATE youtube_live_time_finalizations SET deferrals = 13 WHERE video_id = 'tf-4'",
    "UPDATE youtube_live_time_finalizations SET outcome = 'skipped' WHERE video_id = 'tf-3'",
    "UPDATE youtube_live_time_finalizations SET queue = 'manual' WHERE video_id = 'tf-3'",
];
const BINARY_HASHES: &str = "WITH payload AS (
        INSERT INTO source_observation_payloads (observation_kind, schema_version, canonical_profile, payload_sha256, payload)
        VALUES ('community_page', 1, 'source-observation-canonical-json-v1', decode(repeat('b', 64), 'hex'), '{}') RETURNING id
    ) INSERT INTO source_observations (provider_id, observation_kind_id, subject_key, observation_key, schema_version,
        contract_generation, scheduled_for, observed_at, scope_sha256, completeness_id, continuity_id, payload_id,
        evidence_sha256, provenance_id, fence_epoch, projection_generation)
    SELECT (SELECT id FROM source_observation_providers WHERE name = 'youtubejs'),
        (SELECT id FROM source_observation_kinds WHERE name = 'community_page'), 'UC_binary', sha256('binary-slot'::bytea),
        1, 1, now(), now(), decode(repeat('a', 64), 'hex'),
        (SELECT id FROM source_observation_completeness_values WHERE name = 'COMPLETE'),
        (SELECT id FROM source_observation_continuity_values WHERE name = 'CONTIGUOUS'), id, decode(repeat('c', 64), 'hex'),
        source_observation_provenance_id('binary', 'migration', 'community_collect'), 1, 1
    FROM payload;
    INSERT INTO source_observation_applications (observation_id, entity_kind_id, entity_key, decision_id)
    SELECT id, source_observation_entity_kind_id('community_window'), 'binary', source_observation_decision_id('APPLIED')
    FROM source_observations;
    INSERT INTO youtube_live_absence_slots (observation_id, scheduled_for, evidence_sha256, effective_at, received_at, scope_sha256, coverage)
    VALUES (100, now(), decode(repeat('c', 64), 'hex'), now(), now(), decode(repeat('a', 64), 'hex'), '{\"requested_channel_ids\":[\"UC_binary\"]}');
    INSERT INTO youtube_content_absence_slots (channel_id, observation_kind, scheduled_for, evidence_sha256, effective_at, received_at, scope_sha256, coverage)
    VALUES ('UC_binary', 'video_list', now(), decode(repeat('c', 64), 'hex'), now(), now(), decode(repeat('a', 64), 'hex'), '{}')";
const HASHED_TABLES: [(&str, &str); 3] = [
    ("source_observations", "chk_source_observation_hashes"),
    (
        "youtube_live_absence_slots",
        "chk_youtube_live_absence_hashes",
    ),
    (
        "youtube_content_absence_slots",
        "chk_youtube_content_absence_hashes",
    ),
];
const LOCK_IDENTITY: Statement = Statement::asset(
    "SELECT id, evidence_sha256 FROM lock_source_observation_identity(
        'youtubejs', 'community_page', 'UC_binary', encode(sha256('binary-slot'::bytea), 'hex'), 1::smallint, 1::bigint)",
);
const LOCK_OBSERVATION: Statement =
    Statement::asset("SELECT evidence_sha256 FROM lock_source_observation($1)");
const APPLICATIONS: Statement = Statement::asset(
    "SELECT count(*) FROM source_observation_applications
     WHERE entity_kind_id = source_observation_entity_kind_id('community_window') AND entity_key = 'binary'
       AND decision_id = source_observation_decision_id('APPLIED')",
);
const DELETE_OBSERVATION: Statement =
    Statement::asset("DELETE FROM source_observations WHERE id = $1");

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_time_finalization_progress_keeps_its_shape() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    lease
        .batch_execute(FINALIZATION_ROWS)
        .await
        .expect("valid progress rows");
    let row = lease
        .query_one(&TIMES_SOURCE, &[])
        .await
        .expect("times source");
    assert_eq!(
        (row.get::<_, String>(0), row.get::<_, bool>(1)),
        ("observed".to_owned(), true)
    );
    for statement in FINALIZATION_REFUSALS {
        rejected(
            lease.batch_execute(statement).await,
            &SqlState::CHECK_VIOLATION,
            statement,
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn observation_hashes_are_32_bytes_and_lock_as_hex() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    lease
        .batch_execute(BINARY_HASHES)
        .await
        .expect("binary hash rows");
    for (table, constraint) in HASHED_TABLES {
        let row = lease
            .query_one_unprepared(&format!(
                "SELECT encode(scope_sha256, 'hex') = repeat('a', 64) AND encode(evidence_sha256, 'hex') = repeat('c', 64) FROM {table}"
            ))
            .await
            .expect("stored hashes");
        assert!(row.get::<_, bool>(0), "{table}");
        let result = lease
            .batch_execute(&format!(
                "UPDATE {table} SET evidence_sha256 = decode('aa', 'hex')"
            ))
            .await;
        violates(result, constraint, table);
    }
    let row = lease
        .query_one(&LOCK_IDENTITY, &[])
        .await
        .expect("lock identity");
    let (id, digest): (i64, String) = (row.get(0), row.get(1));
    assert_eq!(digest, "c".repeat(64));
    let locked: String = lease
        .query_one(&LOCK_OBSERVATION, &[&id])
        .await
        .expect("lock observation")
        .get(0);
    assert_eq!(locked, "c".repeat(64));
    let count = async || -> i64 {
        lease
            .query_one(&APPLICATIONS, &[])
            .await
            .expect("applications")
            .get(0)
    };
    assert_eq!(
        count().await,
        1,
        "orphan cleanup keeps audits whose source remains"
    );
    lease
        .execute(&DELETE_OBSERVATION, &[&id])
        .await
        .expect("delete observation");
    assert_eq!(count().await, 0);
}
