use std::time::{Duration, Instant};

use hololive_dbtest::TestDatabase;

use super::super::config::{
    Config, LiveEndFinalizer, PoolBounds, Retention, RetentionAges, TargetProjection,
};
use crate::youtube::sourceobservation::{ChannelPolicy, Graces};
use crate::youtube::targetprojection::{default_policy_schedules, live_freshness_budget};
use hololive_shared::contracts::sourceobservation::ObservationKind as Kind;
use hololive_shared::contracts::sourceobservation::{
    CommunityPageCoverageV1, CommunityPayloadV1, Completeness, Continuity, Envelope, LeaseProof,
    ObservationKind, Provider, marshal_payload_v1,
};
use hololive_shared::postgres::{Pool, Querier, Statement};
use hololive_shared::rfc3339::Timestamp;
use hololive_shared::runtimepolicy::POSTGRES_RUNTIME_ROLE_USER;
use time::OffsetDateTime;

pub async fn database() -> (TestDatabase, Pool) {
    let db = TestDatabase::new().await;
    let pool = db.open_role_pool(POSTGRES_RUNTIME_ROLE_USER).await;
    (db, pool)
}

pub fn config() -> Config {
    Config {
        enabled: true,
        pool: PoolBounds {
            min_conns: 1,
            max_conns: 4,
        },
        consumer_workers: 2,
        db_operation_concurrency: 3,
        claim_batch_size: 4,
        claim_lease: Duration::from_mins(1),
        claim_interval: Duration::from_secs(2),
        transaction_timeout: Duration::from_secs(10),
        shutdown_timeout: Duration::from_secs(30),
        retention: Retention {
            interval: Duration::from_mins(2),
            batch_size: 1000,
            ages: RetentionAges::default(),
        },
        target_projection: TargetProjection {
            interval: Duration::from_secs(5),
            validity: Duration::from_hours(1),
        },
        live_end_finalizer: LiveEndFinalizer {
            enabled: true,
            interval: Duration::from_mins(1),
        },
        graces: Graces {
            content: Duration::ZERO,
            live: Duration::from_mins(2),
            live_unresolvable: Duration::from_mins(10),
        },
        time_finalization_backlog_batch_size: 0,
        channel_policy: ChannelPolicy::default(),
    }
}

pub fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

const SEED_PENDING: Statement = Statement::asset(
    "WITH payload AS (
 INSERT INTO source_observation_payloads
 (observation_kind, schema_version, canonical_profile, payload_sha256, payload)
 VALUES ('community_page', 1, 'source-observation-canonical-json-v1', decode($1,'hex'), $2::text::jsonb)
 ON CONFLICT (observation_kind,schema_version,canonical_profile,payload_sha256)
 DO UPDATE SET payload=EXCLUDED.payload
 RETURNING id
), observation AS (
 INSERT INTO source_observations
 (provider_id, observation_kind_id, subject_key, observation_key, schema_version,
  contract_generation, scheduled_for, observed_at, scope_sha256, completeness_id,
  continuity_id, payload_id, evidence_sha256, provenance_id, fence_epoch, projection_generation)
 SELECT (SELECT id FROM source_observation_providers WHERE name = 'youtubejs'), (SELECT id FROM source_observation_kinds WHERE name = 'community_page'), 'UC_RECOVERY', decode($3,'hex'), 1,
  1, $4::text::timestamptz, $4::text::timestamptz, decode($5,'hex'), (SELECT id FROM source_observation_completeness_values WHERE name = 'COMPLETE'), (SELECT id FROM source_observation_continuity_values WHERE name = 'CONTIGUOUS'), payload.id,
  decode($6,'hex'), source_observation_provenance_id('recovery-job', 'dbtest', 'community_collect'), 1, 1 FROM payload
 RETURNING id
)
INSERT INTO source_observation_queue(observation_id) SELECT id FROM observation",
);

fn recovery_envelope(minutes_ago: i64) -> Envelope {
    let now = OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .expect("whole second");
    let scheduled = Timestamp::new(now - time::Duration::minutes(minutes_ago)).expect("timestamp");
    let payload = marshal_payload_v1(&CommunityPayloadV1 {
        channel_id: "UC_RECOVERY".to_owned(),
        coverage: CommunityPageCoverageV1 {
            channel_id: "UC_RECOVERY".to_owned(),
            max_results: 10,
            page_count: 1,
            exhausted: true,
            ..CommunityPageCoverageV1::default()
        },
        ..CommunityPayloadV1::default()
    })
    .expect("payload");
    Envelope {
        provider: Provider::YouTubeJs,
        observation_kind: ObservationKind::CommunityPage,
        subject_key: "UC_RECOVERY".to_owned(),
        observation_key: String::new(),
        schema_version: 1,
        contract_generation: 1,
        scheduled_for: scheduled,
        observed_at: scheduled,
        source_event_at: None,
        scope_sha256: String::new(),
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
        payload,
        schedule_observed_at: std::collections::BTreeMap::new(),
        payload_sha256: String::new(),
        evidence_sha256: String::new(),
        collector_instance: "dbtest".to_owned(),
        lease: LeaseProof {
            job_key: "recovery-job".to_owned(),
            collection_job_kind: "community_collect".to_owned(),
            owner_instance: "dbtest".to_owned(),
            fence_epoch: 1,
            projection_generation: 1,
            scheduled_for: scheduled,
        },
    }
    .prepare()
    .expect("prepared envelope")
}

pub async fn seed_recovery_queue(admin: &Pool) {
    let lease = admin.acquire().await.expect("admin lease");
    for minutes_ago in [2, 1] {
        let envelope = recovery_envelope(minutes_ago);
        let scheduled = envelope.scheduled_for.to_string();
        lease
            .execute(
                &SEED_PENDING,
                &[
                    &envelope.payload_sha256,
                    &envelope.payload,
                    &envelope.observation_key,
                    &scheduled,
                    &envelope.scope_sha256,
                    &envelope.evidence_sha256,
                ],
            )
            .await
            .expect("seed pending observation");
    }
}

const QUEUE_ROW: Statement = Statement::asset(
    "SELECT status, lease_token FROM source_observation_queue WHERE observation_id = $1",
);

const PENDING_COUNT: Statement =
    Statement::asset("SELECT count(*) FROM source_observation_queue WHERE status = 'PENDING'");

pub async fn queue_row(admin: &Pool, observation_id: i64) -> (String, Option<String>) {
    let lease = admin.acquire().await.expect("admin lease");
    let row = lease
        .query_one(&QUEUE_ROW, &[&observation_id])
        .await
        .expect("queue row");
    (row.get(0), row.get(1))
}

pub async fn pending_count(admin: &Pool) -> i64 {
    let lease = admin.acquire().await.expect("admin lease");
    lease
        .query_one(&PENDING_COUNT, &[])
        .await
        .expect("pending count")
        .get(0)
}

pub async fn exec(admin: &Pool, sql: &str) {
    admin
        .acquire()
        .await
        .expect("admin")
        .batch_execute(sql)
        .await
        .unwrap_or_else(|error| panic!("fixture failed: {error}"));
}

pub fn live_budget() -> Duration {
    let schedules = default_policy_schedules();
    live_freshness_budget(schedules[&Kind::LiveSnapshot].poll_interval)
}
