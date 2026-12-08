use hololive_shared::postgres::{Error, Pool, Querier, SqlState, Statement};

use super::{lease, rejected};
use crate::TestDatabase;

const INSERT: Statement = Statement::asset(
    "WITH payload AS (
        INSERT INTO source_observation_payloads (observation_kind, schema_version, canonical_profile, payload_sha256, payload)
        VALUES ('community_page', 1, 'source-observation-canonical-json-v1', sha256($1::text::bytea), '{}') RETURNING id
    ) INSERT INTO source_observations (provider_id, observation_kind_id, completeness_id, continuity_id, subject_key,
        observation_key, schema_version, contract_generation, scheduled_for, observed_at, scope_sha256, payload_id,
        evidence_sha256, provenance_id, fence_epoch, projection_generation)
    SELECT $4::int, $5::int, $6::int, $7::int, $1::text, sha256($1::text::bytea), 1, 1, now(), now(),
        decode(repeat('a', 64), 'hex'), payload.id, decode(repeat('c', 64), 'hex'),
        source_observation_provenance_id('job-vocab', $3::text, 'community_collect'), 1, $2::bigint
    FROM payload",
);
const NAMES: Statement = Statement::asset(
    "SELECT provider.name, kind.name, completeness.name, continuity.name
     FROM source_observations AS observation
     JOIN source_observation_providers AS provider ON provider.id = observation.provider_id
     JOIN source_observation_kinds AS kind ON kind.id = observation.observation_kind_id
     JOIN source_observation_completeness_values AS completeness ON completeness.id = observation.completeness_id
     JOIN source_observation_continuity_values AS continuity ON continuity.id = observation.continuity_id
     WHERE observation.subject_key = $1",
);
const FENCED_LEASE: &str = "INSERT INTO youtube_collection_projection_generations
        (generation, status, row_count, projection_sha256, valid_until, activated_at) OVERRIDING SYSTEM VALUE
    VALUES (9201, 'RETIRED', 0, repeat('c', 64), now(), now());
    INSERT INTO youtube_collection_job_leases (job_key, provider, job_class, collection_job_kind, subject_key,
        projection_generation, poll_interval_ms, slot_state, scheduled_for, next_due_at, owner_instance, lease_expires_at, fence_epoch)
    VALUES ('job-vocab', 'youtubejs', 'SUBJECT', 'community_collect', 'fenced', 9201, 120000,
        'ACTIVE', now(), now(), 'collector-c', now() + interval '1 minute', 1);
    GRANT USAGE ON SCHEMA public TO hololive_collector_c;
    GRANT SELECT, INSERT ON source_observations, source_observation_payloads TO hololive_collector_c;
    GRANT SELECT ON source_observation_providers, source_observation_kinds,
        source_observation_completeness_values, source_observation_continuity_values TO hololive_collector_c;
    GRANT USAGE ON SEQUENCE source_observations_id_seq, source_observation_payloads_id_seq TO hololive_collector_c;
    GRANT EXECUTE ON FUNCTION source_observation_provenance_id(text, text, text) TO hololive_collector_c";

struct Collector<'a> {
    pool: &'a Pool,
    instance: &'a str,
    generation: i64,
}

async fn insert(collector: &Collector<'_>, subject: &str, ids: [i32; 4]) -> Result<u64, Error> {
    let lease = collector.pool.acquire().await.expect("lease");
    let [provider, kind, completeness, continuity] = ids;
    lease
        .execute(
            &INSERT,
            &[
                &subject,
                &collector.generation,
                &collector.instance,
                &provider,
                &kind,
                &completeness,
                &continuity,
            ],
        )
        .await
}

fn collector_a(pool: &Pool) -> Collector<'_> {
    Collector {
        pool,
        instance: "collector-a",
        generation: 1,
    }
}

async fn names(pool: &Pool, subject: &str) -> [String; 4] {
    let row = pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&NAMES, &[&subject])
        .await
        .expect("vocabulary names");
    [row.get(0), row.get(1), row.get(2), row.get(3)]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn observations_store_vocabulary_as_dictionary_ids() {
    let database = TestDatabase::new().await;
    let pool = database.pool();
    insert(&collector_a(pool), "identified", [2, 1, 2, 2])
        .await
        .expect("insert");
    assert_eq!(
        names(pool, "identified").await,
        ["youtubejs", "community_page", "PARTIAL", "GAP_UNRESOLVED"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn observations_reject_unknown_ids_and_uncontracted_pairs() {
    let database = TestDatabase::new().await;
    for (subject, ids) in [
        ("unknown-completeness", [2, 1, 9, 1]),
        ("unknown-continuity", [2, 1, 1, 9]),
        ("no-contract", [3, 1, 1, 1]),
    ] {
        let result = insert(&collector_a(database.pool()), subject, ids).await;
        rejected(result, &SqlState::FOREIGN_KEY_VIOLATION, subject);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collector_observations_must_match_the_leased_provider() {
    let database = TestDatabase::new().await;
    lease(&database)
        .await
        .batch_execute(FENCED_LEASE)
        .await
        .expect("fenced lease");
    let pool = database.open_role_pool("hololive_collector_c").await;
    let collector = Collector {
        pool: &pool,
        instance: "collector-c",
        generation: 9201,
    };
    insert(&collector, "fenced", [2, 1, 1, 1])
        .await
        .expect("leased provider");
    let other = insert(&collector, "fenced-other-provider", [1, 1, 1, 1]).await;
    rejected(other, &SqlState::INSUFFICIENT_PRIVILEGE, "other provider");
    assert_eq!(names(database.pool(), "fenced").await[0], "youtubejs");
}
