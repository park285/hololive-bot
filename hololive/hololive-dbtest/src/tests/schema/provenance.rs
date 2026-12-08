use hololive_shared::postgres::{Lease, Querier, SqlState, Statement};

use super::{finalize_live_session, lease, protected, rejected};
use crate::TestDatabase;

const SEED: &str = "WITH payload AS (
        INSERT INTO source_observation_payloads (observation_kind, schema_version, canonical_profile, payload_sha256, payload)
        VALUES ('community_page', 1, 'source-observation-canonical-json-v1', decode(repeat('b', 64), 'hex'), '{}') RETURNING id
    ) INSERT INTO source_observations (provider_id, observation_kind_id, subject_key, observation_key, schema_version,
        contract_generation, scheduled_for, observed_at, scope_sha256, completeness_id, continuity_id, payload_id,
        evidence_sha256, provenance_id, fence_epoch, projection_generation)
    SELECT (SELECT id FROM source_observation_providers WHERE name = 'youtubejs'),
        (SELECT id FROM source_observation_kinds WHERE name = 'community_page'), row.subject, sha256(row.subject::bytea), 1, 1,
        now(), now(), decode(repeat('a', 64), 'hex'),
        (SELECT id FROM source_observation_completeness_values WHERE name = 'COMPLETE'),
        (SELECT id FROM source_observation_continuity_values WHERE name = 'CONTIGUOUS'), payload.id,
        decode(repeat('c', 64), 'hex'), source_observation_provenance_id(row.job, row.instance, 'community_collect'), 1, 1
    FROM payload CROSS JOIN (VALUES
        ('leased', 'collector-a', 'job-leased'),
        ('live', 'collector-a', 'job-live'),
        ('shared', 'collector-a', 'job-leased')
    ) AS row(subject, instance, job);
    INSERT INTO youtube_collection_projection_generations
        (generation, status, row_count, projection_sha256, valid_until, activated_at) OVERRIDING SYSTEM VALUE
    VALUES (9103, 'RETIRED', 0, repeat('c', 64), now(), now());
    UPDATE source_observations SET projection_generation = 9103;
    INSERT INTO youtube_collection_job_leases (job_key, provider, job_class, collection_job_kind, subject_key,
        projection_generation, poll_interval_ms, slot_state, scheduled_for, next_due_at, owner_instance, lease_expires_at)
    VALUES ('job-leased', 'youtubejs', 'SUBJECT', 'community_collect', 'leased', 9103, 120000,
        'ACTIVE', now(), now(), 'collector-a', now() + interval '1 minute');
    INSERT INTO youtube_live_sessions (video_id, channel_id, status, lifecycle_origin)
    VALUES ('vocab-live', 'UC_vocab', 'LIVE', 'observed');
    INSERT INTO source_observation_applications (observation_id, entity_kind_id, entity_key, decision_id)
    SELECT id, source_observation_entity_kind_id('community_window'), 'UC_vocab', source_observation_decision_id('CANONICALIZED')
    FROM source_observations WHERE subject_key = 'shared'";
const OBSERVATION: Statement =
    Statement::asset("SELECT id FROM source_observations WHERE subject_key = $1");
const PROVENANCES: Statement =
    Statement::asset("SELECT count(id) FROM source_observation_provenances");
const MISMATCHED: Statement = Statement::asset(
    "SELECT count(o.id) FROM source_observations AS o
     JOIN source_observation_provenances AS p ON p.id = o.provenance_id
     WHERE p.collector_instance <> 'collector-a' OR p.collection_job_kind <> 'community_collect'
        OR p.job_key <> CASE o.subject_key WHEN 'live' THEN 'job-live' ELSE 'job-leased' END
        OR octet_length(o.observation_key) <> 32 OR o.observation_key <> sha256(o.subject_key::bytea)",
);
const LOCK_IDENTITY: Statement = Statement::asset(
    "SELECT id, evidence_sha256 FROM lock_source_observation_identity(
        'youtubejs', 'community_page', 'leased', encode(sha256('leased'::bytea), 'hex'), 1::smallint, 1::bigint)",
);
const LOCKED_KEY: Statement = Statement::asset(
    "SELECT observation_key = encode(sha256('leased'::bytea), 'hex') FROM lock_source_observation($1)",
);
const RELEASE_LEASES: Statement = Statement::asset(
    "UPDATE youtube_collection_job_leases SET slot_state = 'IDLE', owner_instance = NULL, lease_expires_at = NULL",
);
const SHORT_KEY: Statement = Statement::asset(
    "UPDATE source_observations SET observation_key = decode('aa', 'hex') WHERE id = $1",
);
const RESOLVE_TWICE: Statement = Statement::asset(
    "SELECT source_observation_provenance_id('job-new', 'collector-b', 'community_collect')
        = source_observation_provenance_id('job-new', 'collector-b', 'community_collect')",
);
const EMPTY_JOB: Statement = Statement::asset(
    "SELECT source_observation_provenance_id('', 'collector-b', 'community_collect')",
);
const AUDIT_MISMATCHES: Statement = Statement::asset(
    "SELECT count(a.observation_id) FROM source_observation_applications AS a
     JOIN source_observation_entity_kinds AS k ON k.id = a.entity_kind_id
     JOIN source_observation_decisions AS d ON d.id = a.decision_id
     JOIN source_observations AS o ON o.id = a.observation_id
     WHERE (o.subject_key = 'live' AND (k.name <> 'youtube_live_session' OR d.name <> 'APPLIED'))
        OR (o.subject_key = 'shared' AND (k.name <> 'community_window' OR d.name <> 'CANONICALIZED'))",
);
const DICTIONARY_SIZES: Statement = Statement::asset(
    "SELECT (SELECT count(id) FROM source_observation_entity_kinds), (SELECT count(id) FROM source_observation_decisions)",
);
const APPLICATION_KEYS: Statement = Statement::asset(
    "SELECT (SELECT array_agg(indexname::text ORDER BY indexname) FROM pg_indexes
             WHERE tablename = 'source_observation_applications'),
        (SELECT array_agg(attribute.attname::text ORDER BY key.ordinality)
         FROM pg_constraint AS constraint_row
         CROSS JOIN LATERAL unnest(constraint_row.conkey) WITH ORDINALITY AS key(attnum, ordinality)
         JOIN pg_attribute AS attribute ON attribute.attrelid = constraint_row.conrelid AND attribute.attnum = key.attnum
         WHERE constraint_row.conrelid = 'public.source_observation_applications'::regclass AND constraint_row.contype = 'p')",
);
const APPLY: Statement = Statement::asset(
    "INSERT INTO source_observation_applications (observation_id, entity_kind_id, entity_key, decision_id)
     VALUES ($1, source_observation_entity_kind_id($2), 'vocab-live', source_observation_decision_id($3))
     ON CONFLICT (observation_id, entity_kind_id, entity_key) DO NOTHING",
);
const END_SESSIONS: Statement =
    Statement::asset("UPDATE youtube_live_sessions SET status = 'ENDED'");
const DROP_KIND: Statement = Statement::asset(
    "DELETE FROM source_observation_entity_kinds WHERE name = 'youtube_live_session'",
);
const DELETE_OBSERVATION: Statement =
    Statement::asset("DELETE FROM source_observations WHERE id = $1");
const REMAINING: Statement = Statement::asset(
    "SELECT count(observation_id) FROM source_observation_applications WHERE observation_id = $1",
);

async fn seeded(database: &TestDatabase) -> Lease {
    let lease = lease(database).await;
    lease.batch_execute(SEED).await.expect("provenance rows");
    let live = observation(&lease, "live").await;
    finalize_live_session(&lease, live, "vocab-live").await;
    lease
}

async fn observation(lease: &Lease, subject: &str) -> i64 {
    lease
        .query_one(&OBSERVATION, &[&subject])
        .await
        .expect("observation")
        .get(0)
}

async fn count(
    lease: &Lease,
    statement: &Statement,
    params: &[&(dyn tokio_postgres::types::ToSql + Sync)],
) -> i64 {
    lease
        .query_one(statement, params)
        .await
        .expect("count")
        .get(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provenance_dictionary_keeps_observation_identity() {
    let database = TestDatabase::new().await;
    let lease = seeded(&database).await;
    assert_eq!(
        count(&lease, &PROVENANCES, &[]).await,
        2,
        "equal provenance tuples share one row"
    );
    assert_eq!(count(&lease, &MISMATCHED, &[]).await, 0);
    let leased_id = observation(&lease, "leased").await;
    let row = lease
        .query_one(&LOCK_IDENTITY, &[])
        .await
        .expect("lock identity");
    assert_eq!(
        (row.get::<_, i64>(0), row.get::<_, String>(1)),
        (leased_id, "c".repeat(64))
    );
    let hex: bool = lease
        .query_one(&LOCKED_KEY, &[&leased_id])
        .await
        .expect("locked key")
        .get(0);
    assert!(hex, "the lock API returns hex observation keys");
    rejected(
        lease.execute(&SHORT_KEY, &[&leased_id]).await,
        &SqlState::CHECK_VIOLATION,
        "short key",
    );
    let stable: bool = lease
        .query_one(&RESOLVE_TWICE, &[])
        .await
        .expect("resolve")
        .get(0);
    assert!(stable);
    assert_eq!(count(&lease, &PROVENANCES, &[]).await, 3);
    rejected(
        lease.query_one(&EMPTY_JOB, &[]).await,
        &SqlState::CHECK_VIOLATION,
        "empty job key",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provenance_dictionary_keeps_lease_and_session_protection() {
    let database = TestDatabase::new().await;
    let lease = seeded(&database).await;
    for subject in ["leased", "shared", "live"] {
        assert!(
            protected(&lease, observation(&lease, subject).await).await,
            "{subject}"
        );
    }
    lease
        .execute(&RELEASE_LEASES, &[])
        .await
        .expect("release leases");
    assert!(!protected(&lease, observation(&lease, "leased").await).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn application_dictionaries_keep_their_natural_keys() {
    let database = TestDatabase::new().await;
    let lease = seeded(&database).await;
    assert_eq!(count(&lease, &AUDIT_MISMATCHES, &[]).await, 0);
    let sizes = lease
        .query_one(&DICTIONARY_SIZES, &[])
        .await
        .expect("dictionary sizes");
    assert_eq!((sizes.get::<_, i64>(0), sizes.get::<_, i64>(1)), (2, 2));
    let keys = lease
        .query_one(&APPLICATION_KEYS, &[])
        .await
        .expect("application keys");
    assert_eq!(
        keys.get::<_, Vec<String>>(0),
        ["source_observation_applications_pkey"]
    );
    assert_eq!(
        keys.get::<_, Vec<String>>(1),
        ["observation_id", "entity_kind_id", "entity_key"]
    );
    let live = observation(&lease, "live").await;
    let replay = lease
        .execute(&APPLY, &[&live, &"youtube_live_session", &"REPLAY"])
        .await
        .expect("replay");
    assert_eq!(replay, 0, "the natural key keeps the first decision");
    let video = lease
        .execute(&APPLY, &[&live, &"youtube_video", &"APPLIED"])
        .await
        .expect("video");
    assert_eq!(video, 1);
    let sizes = lease
        .query_one(&DICTIONARY_SIZES, &[])
        .await
        .expect("dictionary sizes");
    assert_eq!(sizes.get::<_, i64>(0), 3, "the resolver adds new kinds");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn application_audits_follow_their_session_and_source() {
    let database = TestDatabase::new().await;
    let lease = seeded(&database).await;
    let live = observation(&lease, "live").await;
    assert!(
        protected(&lease, live).await,
        "live sessions protect their audit source"
    );
    lease
        .execute(&END_SESSIONS, &[])
        .await
        .expect("end sessions");
    assert!(!protected(&lease, live).await);
    let restricted = rejected(
        lease.execute(&DROP_KIND, &[]).await,
        &SqlState::RESTRICT_VIOLATION,
        "referenced kind",
    );
    assert_eq!(
        restricted.constraint(),
        Some("fk_source_application_entity_kind")
    );
    lease
        .execute(&DELETE_OBSERVATION, &[&live])
        .await
        .expect("delete observation");
    assert_eq!(
        count(&lease, &REMAINING, &[&live]).await,
        0,
        "applications cascade"
    );
}
