use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::{LeaseProof, ObservationKind};
use hololive_shared::postgres::{Querier, Statement, ToSql, Tx};

use super::super::finalize::write_applications;
use super::super::retention::MAX_WINDOWS;
use super::super::{
    Application, Decision, EntityKind, Error, MAX_RETENTION_BATCH_SIZE, Observation, Reconcile,
    Reconciled, RetentionConfig, RetentionResult,
};
use super::retention::{age_observations, evidence_part, processed};
use super::support::{
    CHANNEL, Fixture, claim_options, community_envelope, community_lease, deadline,
};
use crate::youtube::reconcile;

const DAY: Duration = Duration::from_hours(24);
const BACKLOG: Statement = Statement::asset(include_str!(
    "../queries/repository_retention_backlog_evidence.sql"
));

struct Apps(Vec<Application>);

impl Reconcile for Apps {
    fn reconcile(
        &self,
        _tx: &Tx<'_>,
        _observation: &Observation,
    ) -> impl Future<Output = Result<Reconciled, Error>> + Send {
        std::future::ready(Ok(Reconciled {
            applications: self.0.clone(),
            ..Reconciled::default()
        }))
    }
}

fn post() -> Application {
    Application::new(EntityKind::CommunityPost, "post", Decision::APPLIED)
}

fn window_and_post() -> Vec<Application> {
    vec![
        Application::new(
            EntityKind::CommunityWindow,
            CHANNEL,
            Decision::Canonicalized,
        ),
        post(),
    ]
}

fn end_candidate(video: &str) -> Vec<Application> {
    vec![Application::new(
        EntityKind::Reconciled(reconcile::EntityKind::LiveSession),
        video,
        Decision::Reconciled(reconcile::Outcome::EndCandidate),
    )]
}

pub async fn ids(fixture: &Fixture, sql: &'static str, params: &[&(dyn ToSql + Sync)]) -> Vec<i64> {
    fixture
        .admin()
        .await
        .query(&Statement::asset(sql), params)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .iter()
        .map(|row| row.get(0))
        .collect()
}

async fn repeats(fixture: &Fixture) -> Vec<i64> {
    ids(
        fixture,
        "SELECT observation_id FROM source_observation_repeats ORDER BY observation_id",
        &[],
    )
    .await
}

async fn repeat_heads(fixture: &Fixture) -> Vec<i64> {
    ids(
        fixture,
        "SELECT observation_id FROM source_observation_repeat_heads ORDER BY observation_id",
        &[],
    )
    .await
}

async fn observations(fixture: &Fixture) -> Vec<i64> {
    ids(
        fixture,
        "SELECT id FROM source_observations ORDER BY id",
        &[],
    )
    .await
}

async fn application_kinds(fixture: &Fixture, observation_id: i64) -> Vec<String> {
    fixture
        .scalar(
            "SELECT coalesce(array_agg(kind.name ORDER BY kind.name), '{}')
             FROM source_observation_applications AS application
             JOIN source_observation_entity_kinds AS kind ON kind.id = application.entity_kind_id
             WHERE application.observation_id = $1",
            &[&observation_id],
        )
        .await
}

async fn publish_finalized(
    fixture: &Fixture,
    proof: &mut LeaseProof,
    applications: &[Application],
    posts: &[&str],
) -> Vec<i64> {
    let repository = fixture.repository();
    let reconcile = Apps(applications.to_vec());
    let mut out = Vec::with_capacity(posts.len());
    for (index, post_id) in posts.iter().enumerate() {
        if index > 0 {
            *proof = fixture.advance_lease(proof, Duration::from_secs(60)).await;
        }
        let id = fixture
            .publish(&community_envelope(proof, &[post_id]))
            .await;
        let batch = repository
            .claim_batch(
                &claim_options(&[ObservationKind::CommunityPage]),
                deadline(),
            )
            .await
            .expect("claim");
        assert_eq!(batch.claims.len(), 1);
        repository
            .finalize(
                &batch.claims[0].claim(&batch.consumer_name),
                &reconcile,
                deadline(),
            )
            .await
            .expect("finalize");
        out.push(id);
    }
    out
}

fn kinds(names: &[&str]) -> Vec<String> {
    names.iter().map(|&name| name.to_owned()).collect()
}

#[tokio::test]
async fn finalize_records_repeat_observation_without_audit_rows() {
    let fixture = Fixture::new().await;
    let mut proof = community_lease(&fixture).await;
    let ids = publish_finalized(
        &fixture,
        &mut proof,
        &window_and_post(),
        &["post-a", "post-a", "post-b"],
    )
    .await;
    assert_eq!(repeats(&fixture).await, [ids[1]]);
    let both = kinds(&["community_post", "community_window"]);
    assert_eq!(application_kinds(&fixture, ids[0]).await, both);
    assert_eq!(
        application_kinds(&fixture, ids[1]).await,
        kinds(&["community_window"])
    );
    assert_eq!(application_kinds(&fixture, ids[2]).await, both);
    assert_eq!(repeat_heads(&fixture).await, [ids[2]]);
}

#[tokio::test]
async fn finalize_keeps_decision_changes_out_of_repeats() {
    let fixture = Fixture::new().await;
    let mut proof = community_lease(&fixture).await;
    publish_finalized(&fixture, &mut proof, &[], &["post-a"]).await;
    proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    let transition = publish_finalized(
        &fixture,
        &mut proof,
        &end_candidate("video-transition"),
        &["post-a"],
    )
    .await;
    proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    let steady = publish_finalized(&fixture, &mut proof, &[], &["post-a", "post-a"]).await;
    assert_eq!(repeats(&fixture).await, [steady[1]]);
    assert_eq!(
        application_kinds(&fixture, transition[0]).await,
        kinds(&["youtube_live_session"])
    );
}

async fn age_queue(fixture: &Fixture, ids: &[i64], age: Duration) {
    let ids = ids.to_vec();
    let millis = i64::try_from(age.as_millis()).expect("millis");
    fixture
        .execute(
            "UPDATE source_observation_queue
             SET processed_at = NOW() - ($2::bigint * INTERVAL '1 millisecond'),
                 updated_at = NOW() - ($2::bigint * INTERVAL '1 millisecond')
             WHERE observation_id = ANY($1)",
            &[&ids, &millis],
        )
        .await;
}

fn table_part<'a>(result: &'a RetentionResult, table: &str) -> &'a RetentionResult {
    result
        .by_table
        .iter()
        .find(|part| part.table == Some(table))
        .unwrap_or_else(|| panic!("missing {table} in {result:?}"))
}

async fn tick(fixture: &Fixture, config: &RetentionConfig) -> RetentionResult {
    fixture
        .repository()
        .run_retention_tick(config, SystemTime::now(), deadline())
        .await
        .expect("retention tick")
}

async fn release_protection(fixture: &Fixture) {
    for sql in [
        "UPDATE youtube_collection_projection_generations SET status = 'RETIRED'",
        "UPDATE youtube_collection_job_leases
         SET slot_state = 'IDLE', owner_instance = NULL, lease_expires_at = NULL, retry_not_before = NULL",
    ] {
        fixture.execute(sql, &[]).await;
    }
}

async fn compaction_fixture(fixture: &Fixture, proof: &mut LeaseProof) -> Vec<i64> {
    let ids = publish_finalized(
        fixture,
        proof,
        &[],
        &[
            "post-a", "post-a", "post-a", "post-a", "post-b", "post-b", "post-b",
        ],
    )
    .await;
    age_observations(fixture, &ids, DAY * 2).await;
    let terminal: Vec<i64> = ids[..2].iter().chain(&ids[3..]).copied().collect();
    age_queue(fixture, &terminal, DAY * 2).await;
    release_protection(fixture).await;
    fixture
        .execute(
            "INSERT INTO source_observation_subject_heads (
                 provider, observation_kind, subject_key, source_observation_id, evidence_sha256, effective_at
             ) VALUES ('youtubejs', 'community_page', 'community-head', $1, repeat('c', 64), now())",
            &[&ids[3]],
        )
        .await;
    ids
}

#[tokio::test]
async fn retention_compacts_aged_repeat_observations_and_resumes() {
    let fixture = Fixture::new().await;
    let mut proof = community_lease(&fixture).await;
    let ids = compaction_fixture(&fixture, &mut proof).await;
    let config = RetentionConfig {
        queue_processed_age: DAY,
        repeat_observation_age: DAY,
        batch_size: MAX_RETENTION_BATCH_SIZE,
        ..RetentionConfig::default()
    };
    let result = tick(&fixture, &config).await;
    let part = table_part(&result, "source_observation_repeats");
    assert_eq!((part.deleted, part.traversals), (2, 1));
    assert_eq!(
        observations(&fixture).await,
        [ids[0], ids[2], ids[3], ids[4], ids[6]]
    );
    fixture
        .execute(
            "UPDATE youtube_collection_projection_generations SET status = 'CURRENT' WHERE generation = $1",
            &[&proof.projection_generation],
        )
        .await;
    proof = fixture.advance_lease(&proof, Duration::from_secs(60)).await;
    let resumed = publish_finalized(&fixture, &mut proof, &[], &["post-b"]).await;
    assert_eq!(
        repeats(&fixture).await,
        [ids[2], ids[3], ids[6], resumed[0]]
    );
    assert_eq!(repeat_heads(&fixture).await, resumed);
    release_protection(&fixture).await;
    let result = tick(&fixture, &config).await;
    assert_eq!(table_part(&result, "source_observation_repeats").deleted, 1);
    assert_eq!(
        observations(&fixture).await,
        [ids[0], ids[2], ids[3], ids[4], resumed[0]]
    );
}

#[derive(Default)]
struct Variant {
    kind: &'static str,
    scope: &'static str,
    source_event_at: Option<SystemTime>,
    generation_shift: i64,
}

async fn copy_observations(
    fixture: &Fixture,
    source: i64,
    (key, count): (&str, i32),
    variant: &Variant,
) -> Vec<i64> {
    ids(
        fixture,
        "INSERT INTO source_observations(
             provider_id,observation_kind_id,subject_key,observation_key,schema_version,contract_generation,scheduled_for,
             observed_at,received_at,scope_sha256,completeness_id,continuity_id,payload_id,evidence_sha256,source_event_at,
             provenance_id,fence_epoch,projection_generation)
         SELECT coalesce(contract.provider_id, source.provider_id), coalesce(contract.observation_kind_id, source.observation_kind_id),
             source.subject_key, sha256(convert_to($2::text || '-' || copy::text, 'UTF8')), source.schema_version,
             source.contract_generation + $4, source.scheduled_for, source.observed_at, source.received_at,
             CASE WHEN $5::text = '' THEN source.scope_sha256 ELSE sha256(convert_to($5::text, 'UTF8')) END,
             source.completeness_id, source.continuity_id, source.payload_id, source.evidence_sha256,
             coalesce($6::timestamptz, source.source_event_at),
             source.provenance_id, source.fence_epoch, source.projection_generation
         FROM source_observations AS source
         CROSS JOIN generate_series(1, $3::int) AS copy
         LEFT JOIN LATERAL (
             SELECT generation.provider_id, generation.observation_kind_id
             FROM observation_contract_generations AS generation
             JOIN source_observation_kinds AS kind ON kind.id = generation.observation_kind_id
             WHERE kind.name = $7::text
             LIMIT 1
         ) AS contract ON true
         WHERE source.id = $1
         ORDER BY copy
         RETURNING id",
        &[&source, &key, &count, &variant.generation_shift, &variant.scope, &variant.source_event_at, &variant.kind],
    )
    .await
}

async fn finalize_direct(fixture: &Fixture, observation_id: i64, applications: &[Application]) {
    let mut lease = fixture.runtime.acquire().await.expect("runtime lease");
    let tx = lease.transaction().await.expect("begin");
    write_applications(&tx, observation_id, applications)
        .await
        .expect("write applications");
    tx.commit().await.expect("commit");
}

#[tokio::test]
async fn repeat_retention_deletes_full_windows() {
    let fixture = Fixture::new().await;
    let mut proof = community_lease(&fixture).await;
    let ids = publish_finalized(
        &fixture,
        &mut proof,
        &[],
        &["post-a", "post-a", "post-a", "post-a", "post-b"],
    )
    .await;
    age_observations(&fixture, &ids, DAY * 2).await;
    release_protection(&fixture).await;
    fixture
        .execute(
            "DELETE FROM source_observation_queue WHERE observation_id = ANY($1)",
            &[&ids],
        )
        .await;
    let config = RetentionConfig {
        repeat_observation_age: DAY,
        batch_size: 1,
        ..RetentionConfig::default()
    };
    let result = tick(&fixture, &config).await;
    let part = table_part(&result, "source_observation_repeats");
    assert_eq!((part.deleted, part.traversals), (3, 1));
    assert_eq!(observations(&fixture).await, [ids[0], ids[4]]);
}

#[tokio::test]
async fn repeat_retention_ends_traversal_at_fresh_repeats() {
    let fixture = Fixture::new().await;
    let mut proof = community_lease(&fixture).await;
    let base = publish_finalized(&fixture, &mut proof, &[], &["post-a"]).await;
    release_protection(&fixture).await;
    let count = i32::try_from(MAX_RETENTION_BATCH_SIZE + 1).expect("count");
    let fresh = copy_observations(&fixture, base[0], ("fresh", count), &Variant::default()).await;
    fixture
        .execute(
            "INSERT INTO source_observation_repeats(observation_id) SELECT unnest($1::bigint[])",
            &[&fresh],
        )
        .await;
    let config = RetentionConfig {
        repeat_observation_age: DAY,
        batch_size: MAX_RETENTION_BATCH_SIZE,
        ..RetentionConfig::default()
    };
    let result = tick(&fixture, &config).await;
    let part = table_part(&result, "source_observation_repeats");
    let scanned = i64::try_from(MAX_RETENTION_BATCH_SIZE).expect("scanned");
    assert_eq!(
        (part.deleted, part.scanned, part.traversals),
        (0, scanned, 1)
    );
}

struct Step {
    name: &'static str,
    variant: Variant,
    marked: bool,
    suppressed: bool,
}

fn variant(
    source_event_at: Option<SystemTime>,
    generation_shift: i64,
    scope: &'static str,
) -> Variant {
    Variant {
        source_event_at,
        generation_shift,
        scope,
        kind: "",
    }
}

fn repeat_steps(event_at: SystemTime) -> [Step; 7] {
    let at = Some(event_at);
    let schedule = || Variant {
        kind: "schedule_snapshot",
        ..Variant::default()
    };
    let step = |name, variant, marked, suppressed| Step {
        name,
        variant,
        marked,
        suppressed,
    };
    [
        step("identical", Variant::default(), true, true),
        step("source event", variant(at, 0, ""), false, false),
        step("same source event", variant(at, 0, ""), true, true),
        step("contract generation", variant(at, 1, ""), false, false),
        step("scope", variant(at, 1, "other-scope"), false, false),
        step("schedule kind", schedule(), false, false),
        step("schedule repeat", schedule(), false, true),
    ]
}

#[tokio::test]
async fn finalize_compares_every_repeat_field() {
    let fixture = Fixture::new().await;
    let mut proof = community_lease(&fixture).await;
    let applications = [post()];
    let base = publish_finalized(&fixture, &mut proof, &applications, &["post-a"]).await;
    let micros = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("clock")
        .as_micros();
    let event_at =
        SystemTime::UNIX_EPOCH + Duration::from_micros(u64::try_from(micros).expect("micros"));
    for (index, step) in repeat_steps(event_at).iter().enumerate() {
        let key = format!("variant-{index}");
        let id = copy_observations(&fixture, base[0], (&key, 1), &step.variant).await[0];
        finalize_direct(&fixture, id, &applications).await;
        assert_eq!(
            repeats(&fixture).await.contains(&id),
            step.marked,
            "{}",
            step.name
        );
        assert_eq!(
            application_kinds(&fixture, id).await.is_empty(),
            step.suppressed,
            "{}",
            step.name
        );
    }
}

#[tokio::test]
async fn finalize_keeps_out_of_order_observations_out_of_repeats() {
    let fixture = Fixture::new().await;
    let mut proof = community_lease(&fixture).await;
    let applications = [post()];
    let base = publish_finalized(&fixture, &mut proof, &applications, &["post-a"]).await;
    let copies =
        copy_observations(&fixture, base[0], ("out-of-order", 2), &Variant::default()).await;
    finalize_direct(&fixture, copies[1], &applications).await;
    finalize_direct(&fixture, copies[0], &applications).await;
    assert_eq!(repeats(&fixture).await, [copies[1]]);
    assert_eq!(repeat_heads(&fixture).await, [copies[1]]);
    assert_eq!(
        application_kinds(&fixture, copies[0]).await,
        kinds(&["community_post"])
    );
}

#[tokio::test]
async fn finalize_advances_live_session_head_on_repeat() {
    let fixture = Fixture::new().await;
    let mut proof = community_lease(&fixture).await;
    let ids = publish_finalized(
        &fixture,
        &mut proof,
        &end_candidate("video-repeat"),
        &["post-a", "post-a"],
    )
    .await;
    assert!(repeats(&fixture).await.contains(&ids[1]));
    assert_eq!(
        application_kinds(&fixture, ids[1]).await,
        Vec::<String>::new()
    );
    let heads = super::repeat::ids(
        &fixture,
        "SELECT observation_id FROM youtube_live_session_application_heads WHERE video_id = 'video-repeat'",
        &[],
    )
    .await;
    assert_eq!(heads, [ids[1]]);
}

async fn seed_protected_prefix(fixture: &Fixture, protected: i32) {
    let ids = processed(fixture, 2).await;
    age_observations(fixture, &ids[..1], DAY * 3).await;
    age_observations(fixture, &ids[1..], DAY * 2).await;
    fixture
        .execute(
            "WITH copies AS (
                 INSERT INTO source_observations(provider_id,observation_kind_id,subject_key,observation_key,schema_version,contract_generation,
                     scheduled_for,observed_at,received_at,scope_sha256,completeness_id,continuity_id,payload_id,evidence_sha256,
                     provenance_id, fence_epoch,projection_generation)
                 SELECT provider_id,observation_kind_id,subject_key,sha256(('protected-copy-'||s)::bytea),schema_version,contract_generation,
                     scheduled_for,observed_at,received_at,scope_sha256,completeness_id,continuity_id,payload_id,evidence_sha256,
                     provenance_id, fence_epoch,projection_generation
                 FROM source_observations CROSS JOIN generate_series(1,$2::int) s WHERE id=$1 RETURNING id
             ) INSERT INTO source_observation_queue(observation_id) SELECT id FROM copies",
            &[&ids[0], &(protected - 1)],
        )
        .await;
    fixture
        .execute(
            "DELETE FROM source_observation_queue WHERE observation_id = $1",
            &[&ids[1]],
        )
        .await;
    release_protection(fixture).await;
}

fn protected_prefix_config() -> RetentionConfig {
    RetentionConfig {
        evidence_age_by_kind: BTreeMap::from([(ObservationKind::CommunityPage, DAY)]),
        batch_size: 1000,
        ..RetentionConfig::default()
    }
}

fn window_total() -> i32 {
    i32::try_from(MAX_WINDOWS * 1000).expect("windows")
}

#[tokio::test]
async fn repeat_retention_resumes_past_protected_prefix() {
    let fixture = Fixture::new().await;
    let protected = window_total() + 500;
    seed_protected_prefix(&fixture, protected).await;
    let first = ids(&fixture, "SELECT min(id) FROM source_observations", &[]).await[0];
    let tail = copy_observations(&fixture, first, ("repeat-tail", 1), &Variant::default()).await;
    assert_eq!(tail.len(), 1);
    fixture
        .execute(
            "INSERT INTO source_observation_repeats(observation_id)
             SELECT id FROM source_observations WHERE id > $1 ON CONFLICT DO NOTHING",
            &[&first],
        )
        .await;
    let config = RetentionConfig {
        repeat_observation_age: DAY,
        batch_size: MAX_RETENTION_BATCH_SIZE,
        ..RetentionConfig::default()
    };
    let result = tick(&fixture, &config).await;
    let part = table_part(&result, "source_observation_repeats");
    assert_eq!(
        (part.deleted, part.scanned, part.traversals),
        (0, i64::from(window_total()), 0)
    );
    let result = tick(&fixture, &config).await;
    let part = table_part(&result, "source_observation_repeats");
    assert_eq!((part.deleted, part.scanned, part.traversals), (1, 501, 1));
    assert_eq!(
        fixture.count("source_observations").await,
        i64::from(protected) + 1
    );
}

async fn seed_later_steps(fixture: &Fixture) {
    for sql in [
        "INSERT INTO source_observation_payloads(observation_kind,schema_version,canonical_profile,payload_sha256,payload,created_at)
         VALUES ('community_page',1,'source-observation-canonical-json-v1',decode(repeat('d',64),'hex'),'{}',now()-interval '2 hours')",
        "INSERT INTO youtube_live_absence_slots(observation_id,scheduled_for,evidence_sha256,effective_at,received_at,scope_sha256,coverage)
         VALUES (91001,now()-interval '31 days',decode(repeat('a',64),'hex'),now()-interval '31 days',now()-interval '31 days',
                 decode(repeat('b',64),'hex'),'{\"requested_channel_ids\":[\"UC_TEST\"]}')",
        "INSERT INTO source_collection_checkpoints (
             provider, observation_kind, subject_key, scope_sha256, contract_generation, last_observation_key,
             last_evidence_sha256, last_scheduled_for, last_success_at, collection_latency_ms, continuity, created_at, updated_at
         ) VALUES
             ('youtubejs','video_list','tick-progress',repeat('a',64),1,'tick-progress:a',repeat('b',64),NOW(),NOW(),1,'NOT_APPLICABLE',
              NOW()-INTERVAL '10 days',NOW()-INTERVAL '10 days'),
             ('youtubejs','video_list','tick-progress',repeat('b',64),1,'tick-progress:b',repeat('b',64),NOW(),NOW(),1,'NOT_APPLICABLE',
              NOW()-INTERVAL '1 hour',NOW()-INTERVAL '1 hour')",
    ] {
        fixture.execute(sql, &[]).await;
    }
}

#[tokio::test]
async fn retention_passes_protected_window_and_continues_later_steps() {
    let fixture = Fixture::new().await;
    seed_protected_prefix(&fixture, 1000).await;
    seed_later_steps(&fixture).await;
    let config = RetentionConfig {
        live_absence_slot_age: DAY * 30,
        checkpoint_history_age: DAY * 7,
        ..protected_prefix_config()
    };
    let result = tick(&fixture, &config).await;
    let part = evidence_part(&result);
    assert_eq!((part.deleted, part.scanned, part.traversals), (1, 1001, 1));
    for table in [
        "source_observation_payloads",
        "youtube_live_absence_slots",
        "source_collection_checkpoints",
    ] {
        assert_eq!(table_part(&result, table).deleted, 1, "{table}");
    }
    let result = tick(&fixture, &config).await;
    let part = evidence_part(&result);
    assert_eq!((part.deleted, part.scanned, part.traversals), (0, 1000, 1));
    assert_eq!(fixture.count("source_observations").await, 1000);
}

#[tokio::test]
async fn retention_stops_at_window_limit_and_resumes_from_cursor() {
    let fixture = Fixture::new().await;
    let protected = window_total() + 500;
    seed_protected_prefix(&fixture, protected).await;
    let config = protected_prefix_config();
    let result = tick(&fixture, &config).await;
    let part = evidence_part(&result);
    assert_eq!(
        (part.deleted, part.scanned, part.traversals),
        (0, i64::from(window_total()), 0)
    );
    let result = tick(&fixture, &config).await;
    let part = evidence_part(&result);
    assert_eq!((part.deleted, part.scanned, part.traversals), (1, 501, 1));
    assert_eq!(
        fixture.count("source_observations").await,
        i64::from(protected)
    );
}

#[tokio::test]
async fn application_audit_is_idempotent_and_cascades_with_parent() {
    let fixture = Fixture::new().await;
    let ids = processed(&fixture, 2).await;
    let insert = Statement::asset(
        "INSERT INTO source_observation_applications
             (observation_id, entity_kind_id, entity_key, decision_id)
         VALUES ($1, source_observation_entity_kind_id('retention_test'), 'same-entity', source_observation_decision_id('APPLIED'))
         ON CONFLICT (observation_id, entity_kind_id, entity_key) DO NOTHING",
    );
    let admin = fixture.admin().await;
    for (id, expected) in [(ids[0], 1), (ids[0], 0), (ids[1], 1)] {
        assert_eq!(
            admin.execute(&insert, &[&id]).await.expect("insert"),
            expected
        );
    }
    let orphan: Option<i64> = None;
    admin
        .execute(&insert, &[&orphan])
        .await
        .expect_err("application without parent");
    fixture
        .execute("DELETE FROM source_observations WHERE id = $1", &[&ids[0]])
        .await;
    let remaining: i64 = fixture
        .scalar(
            "SELECT count(*) FROM source_observation_applications
             WHERE entity_kind_id = (SELECT kind.id FROM source_observation_entity_kinds AS kind WHERE kind.name = 'retention_test')
               AND entity_key = 'same-entity'",
            &[],
        )
        .await;
    assert_eq!(remaining, 1);
}

#[tokio::test]
async fn retention_backlog_does_not_claim_empty_beyond_protected_scan_limit() {
    let fixture = Fixture::new().await;
    let ids = processed(&fixture, 3).await;
    age_observations(&fixture, &ids, DAY * 2).await;
    age_observations(&fixture, &ids[..2], DAY * 3).await;
    fixture
        .execute(
            "DELETE FROM source_observation_queue WHERE observation_id = $1",
            &[&ids[2]],
        )
        .await;
    release_protection(&fixture).await;
    let kinds = vec!["community_page"];
    let cutoffs = vec![SystemTime::now() - DAY];
    let admin = fixture.admin().await;
    for (limit, known) in [(2_i64, false), (3, true)] {
        let row = admin
            .query_one(&BACKLOG, &[&kinds, &cutoffs, &limit])
            .await
            .expect("backlog");
        let oldest: Option<SystemTime> = row.get(0);
        assert_eq!(row.get::<_, bool>(1), known, "limit {limit}");
        if known {
            let age = SystemTime::now()
                .duration_since(oldest.expect("oldest"))
                .expect("age");
            assert!(age.abs_diff(DAY * 2) <= Duration::from_secs(1), "{age:?}");
        }
    }
}
