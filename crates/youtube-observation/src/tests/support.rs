use std::time::{Duration, Instant, SystemTime};

use hololive_collector_core::collection::RunOutput;
use hololive_collector_lease::publish::{self, Prepared, PublishResult, Terminal};
use hololive_db::postgres::{FromSql, Lease, Pool, Querier, Statement, ToSql};
use hololive_dbtest::TestDatabase;
use hololive_model::contracts::sourceobservation::{
    CommunityPageCoverageV1, CommunityPayloadV1, CommunityPostV1, Completeness, Continuity,
    Envelope, LeaseProof, ObservationKind, Provider, SCHEMA_VERSION_V1, marshal_payload_v1,
};
use hololive_shared::rfc3339::Timestamp;
use tokio_util::sync::CancellationToken;

use super::super::{
    ClaimOptions, Consumer, Error, Graces, Repository, RetentionBudget, RetentionConfig,
    RetentionResult,
};

pub const ROLE: &str = "hololive_runtime";
pub const CHANNEL: &str = "UC_TEST";
pub const LEASE_OWNER: &str = "api-a";

const SEED_PROJECTION: Statement = Statement::asset(
    "INSERT INTO youtube_collection_projection_generations (
         status, row_count, projection_sha256, valid_until, activated_at
     ) VALUES ('CURRENT', 1, repeat('a', 64), NOW() + INTERVAL '1 day', NOW())
     RETURNING generation",
);
const SEED_TARGET: Statement = Statement::asset(
    "INSERT INTO youtube_collection_targets (
         projection_generation, subject_key, observation_kind,
         priority, poll_interval_ms, enabled, member_since_generation
     ) VALUES ($1, $2, $3, 50, 60000, TRUE, $1)",
);
const SEED_LEASE: Statement = Statement::asset(
    "INSERT INTO youtube_collection_job_leases (
         job_key, provider, job_class, collection_job_kind, subject_key,
         projection_generation, poll_interval_ms, slot_state, scheduled_for,
         next_due_at, fence_epoch, owner_instance, lease_expires_at,
         membership_kinds, membership_exact_subject, membership_target_count
     ) VALUES ($1, $2, $3, $4, $5, $6, 60000, 'ACTIVE', $7, $7, $8, $9, NOW() + INTERVAL '1 hour',
               CASE $4
                   WHEN 'youtubejs_content' THEN ARRAY['shorts_list', 'video_list']
                   WHEN 'youtubejs_channel_metadata' THEN ARRAY['channel_photo', 'channel_profile']
                   WHEN 'holodex_schedule' THEN ARRAY['live_snapshot', 'schedule_snapshot']
                   ELSE ARRAY[$10]::text[]
               END, $11, 1)",
);
const ADVANCE_LEASE: Statement = Statement::asset(
    "UPDATE youtube_collection_job_leases
     SET slot_state = 'ACTIVE', owner_instance = $2, lease_expires_at = NOW() + INTERVAL '1 hour',
         retry_not_before = NULL, fence_epoch = $3, scheduled_for = $4, next_due_at = $4
     WHERE job_key = $1",
);
const LIVE_GENERATION: Statement = Statement::asset(
    "UPDATE observation_contract_generations SET current_generation = $1
     WHERE provider = 'youtubejs' AND observation_kind = 'live_snapshot'",
);

pub fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

impl Repository {
    pub async fn run_retention_tick(
        &self,
        config: &RetentionConfig,
        now: SystemTime,
        deadline: Instant,
    ) -> Result<RetentionResult, Error> {
        let stop = CancellationToken::new();
        self.run_retention_tick_until(
            config,
            &RetentionBudget {
                now,
                deadline,
                stop: &stop,
            },
        )
        .await
    }
}

pub fn at(text: &str) -> Timestamp {
    text.parse().expect("timestamp")
}

pub struct Fixture {
    pub db: TestDatabase,
    pub runtime: Pool,
}

impl Fixture {
    pub async fn new() -> Self {
        let db = TestDatabase::new().await;
        let runtime = db.open_role_pool(ROLE).await;
        Self { db, runtime }
    }

    pub fn repository(&self) -> Repository {
        Repository::new(self.runtime.clone())
    }

    pub fn consumer(&self) -> Consumer {
        Consumer::new(self.repository(), Graces::default())
    }

    pub async fn admin(&self) -> Lease {
        self.db.pool().acquire().await.expect("admin lease")
    }

    pub async fn execute(&self, sql: &'static str, params: &[&(dyn ToSql + Sync)]) -> u64 {
        self.admin()
            .await
            .execute(&Statement::asset(sql), params)
            .await
            .unwrap_or_else(|error| panic!("execute {sql}: {error}"))
    }

    pub async fn scalar<T: for<'a> FromSql<'a>>(
        &self,
        sql: &'static str,
        params: &[&(dyn ToSql + Sync)],
    ) -> T {
        self.admin()
            .await
            .query_one(&Statement::asset(sql), params)
            .await
            .unwrap_or_else(|error| panic!("query {sql}: {error}"))
            .get(0)
    }

    pub async fn count(&self, table: &'static str) -> i64 {
        let sql: &'static str = format!("SELECT count(*) FROM {table}").leak();
        self.scalar(sql, &[]).await
    }

    pub async fn seed_lease(
        &self,
        (provider, kind): (Provider, ObservationKind),
        subject: &str,
        job_kind: &str,
    ) -> LeaseProof {
        let admin = self.admin().await;
        let live =
            hololive_model::contracts::sourceobservation::LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION;
        admin
            .execute(&LIVE_GENERATION, &[&live])
            .await
            .expect("contract generation");
        let generation: i64 = admin
            .query_one(&SEED_PROJECTION, &[])
            .await
            .expect("projection")
            .get(0);
        admin
            .execute(&SEED_TARGET, &[&generation, &subject, &kind.as_str()])
            .await
            .expect("target");
        let proof = proof(job_kind, subject, generation);
        insert_lease(&admin, &proof, (provider, kind, subject)).await;
        proof
    }
}

async fn insert_lease(
    admin: &Lease,
    proof: &LeaseProof,
    (provider, kind, subject): (Provider, ObservationKind, &str),
) {
    let job_kind = proof.collection_job_kind.as_str();
    let global = job_kind.starts_with("holodex_") || job_kind == "official_schedule";
    let class = if global { "GLOBAL" } else { "SUBJECT" };
    let exact = !job_kind.starts_with("holodex_");
    let scheduled = hololive_youtube_canonical::model::system_time(proof.scheduled_for);
    admin
        .execute(
            &SEED_LEASE,
            &[
                &proof.job_key,
                &provider.as_str(),
                &class,
                &job_kind,
                &subject,
                &proof.projection_generation,
                &scheduled,
                &proof.fence_epoch,
                &proof.owner_instance,
                &kind.as_str(),
                &exact,
            ],
        )
        .await
        .expect("seed lease");
}

impl Fixture {
    pub async fn advance_lease(&self, proof: &LeaseProof, delta: Duration) -> LeaseProof {
        let scheduled_for = Timestamp::new(proof.scheduled_for.get() + delta).expect("advance");
        self.advance_lease_to(proof, scheduled_for).await
    }

    pub async fn advance_lease_to(
        &self,
        proof: &LeaseProof,
        scheduled_for: Timestamp,
    ) -> LeaseProof {
        let mut next = proof.clone();
        next.fence_epoch += 1;
        next.scheduled_for = scheduled_for;
        let scheduled = hololive_youtube_canonical::model::system_time(next.scheduled_for);
        self.admin()
            .await
            .execute(
                &ADVANCE_LEASE,
                &[
                    &next.job_key,
                    &next.owner_instance,
                    &next.fence_epoch,
                    &scheduled,
                ],
            )
            .await
            .expect("advance lease");
        next
    }

    pub async fn publish(&self, envelope: &Envelope) -> i64 {
        let published = self.publish_all(vec![envelope.clone()]).await;
        published.results[0].observation_id
    }

    pub async fn publish_all(&self, envelopes: Vec<Envelope>) -> PublishResult {
        self.try_publish_all(envelopes)
            .await
            .expect("publish observation")
    }

    pub async fn try_publish_all(
        &self,
        envelopes: Vec<Envelope>,
    ) -> Result<PublishResult, publish::Error> {
        publish_on(self.db.pool().clone(), envelopes).await
    }
}

pub fn proof(job_kind: &str, subject: &str, generation: i64) -> LeaseProof {
    LeaseProof {
        job_key: format!("job:{job_kind}:{subject}"),
        collection_job_kind: job_kind.to_owned(),
        owner_instance: "collector-a".to_owned(),
        fence_epoch: 1,
        projection_generation: generation,
        scheduled_for: at("2026-08-14T01:00:00Z"),
    }
}

pub struct Spec<'a> {
    pub provider: Provider,
    pub kind: ObservationKind,
    pub subject: &'a str,
    pub completeness: Completeness,
    pub continuity: Continuity,
}

pub fn envelope(spec: &Spec<'_>, proof: &LeaseProof, payload: String, generation: i64) -> Envelope {
    versioned_envelope(spec, proof, payload, (SCHEMA_VERSION_V1, generation))
}

pub fn versioned_envelope(
    spec: &Spec<'_>,
    proof: &LeaseProof,
    payload: String,
    (schema_version, generation): (i16, i64),
) -> Envelope {
    Envelope {
        provider: spec.provider,
        observation_kind: spec.kind,
        subject_key: spec.subject.to_owned(),
        observation_key: String::new(),
        schema_version,
        contract_generation: generation,
        scheduled_for: proof.scheduled_for,
        observed_at: Timestamp::new(proof.scheduled_for.get() + Duration::from_secs(1))
            .expect("observed at"),
        source_event_at: None,
        scope_sha256: String::new(),
        completeness: spec.completeness,
        continuity: spec.continuity,
        payload,
        schedule_observed_at: std::collections::BTreeMap::new(),
        payload_sha256: String::new(),
        evidence_sha256: String::new(),
        collector_instance: proof.owner_instance.clone(),
        lease: proof.clone(),
    }
    .prepare()
    .expect("prepare envelope")
}

pub fn community_envelope(proof: &LeaseProof, post_ids: &[&str]) -> Envelope {
    let payload = marshal_payload_v1(&CommunityPayloadV1 {
        channel_id: CHANNEL.to_owned(),
        posts: post_ids
            .iter()
            .map(|post_id| CommunityPostV1 {
                post_id: (*post_id).to_owned(),
                channel_id: CHANNEL.to_owned(),
                ..CommunityPostV1::default()
            })
            .collect(),
        coverage: CommunityPageCoverageV1 {
            channel_id: CHANNEL.to_owned(),
            max_results: 10,
            page_count: 1,
            exhausted: true,
            ..CommunityPageCoverageV1::default()
        },
    })
    .expect("community payload");
    let spec = Spec {
        provider: Provider::YouTubeJs,
        kind: ObservationKind::CommunityPage,
        subject: CHANNEL,
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
    };
    envelope(&spec, proof, payload, 1)
}

pub async fn community_lease(fixture: &Fixture) -> LeaseProof {
    fixture
        .seed_lease(
            (Provider::YouTubeJs, ObservationKind::CommunityPage),
            CHANNEL,
            "community_collect",
        )
        .await
}

pub fn claim_options(kinds: &[ObservationKind]) -> ClaimOptions {
    ClaimOptions {
        consumer_name: "youtube-community-processor".to_owned(),
        lease_owner: LEASE_OWNER.to_owned(),
        kinds: kinds.to_vec(),
        limit: 10,
        lease_duration: Duration::from_secs(30),
    }
}

impl Fixture {
    pub async fn consume(&self, consumer: &Consumer, envelope: &Envelope) -> i64 {
        let id = self.publish(envelope).await;
        let batch = consumer
            .repository()
            .claim_batch(&claim_options(&[envelope.observation_kind]), deadline())
            .await
            .expect("claim");
        assert_eq!(batch.claims.len(), 1);
        consumer
            .consume_claim(&batch.claims[0].claim(&batch.consumer_name), deadline())
            .await
            .expect("consume");
        id
    }

    pub async fn applications(&self) -> Vec<String> {
        self.admin()
            .await
            .query(&APPLICATIONS, &[])
            .await
            .expect("applications")
            .iter()
            .map(|row| row.get(0))
            .collect()
    }
}

const APPLICATIONS: Statement = Statement::asset(
    "SELECT entity_kind.name || ':' || application.entity_key || ':' || decision.name
     FROM source_observation_applications AS application
     JOIN source_observation_entity_kinds AS entity_kind ON entity_kind.id = application.entity_kind_id
     JOIN source_observation_decisions AS decision ON decision.id = application.decision_id
     ORDER BY 1",
);

const SEED_EXTRA_TARGET: Statement = Statement::asset(
    "INSERT INTO youtube_collection_targets (
         projection_generation, subject_key, observation_kind,
         priority, poll_interval_ms, enabled, member_since_generation
     ) VALUES ($1, $2, $3, 50, 60000, TRUE, $1)
     ON CONFLICT (projection_generation, subject_key, observation_kind) DO NOTHING",
);

impl Fixture {
    pub async fn seed_additional_lease(
        &self,
        existing: &LeaseProof,
        (kind, subject): (ObservationKind, &str),
        job_kind: &str,
    ) -> LeaseProof {
        let admin = self.admin().await;
        admin
            .execute(
                &SEED_EXTRA_TARGET,
                &[&existing.projection_generation, &subject, &kind.as_str()],
            )
            .await
            .expect("additional target");
        let mut proof = existing.clone();
        proof.job_key = format!("job:{job_kind}:{subject}");
        proof.collection_job_kind = job_kind.to_owned();
        insert_lease(&admin, &proof, (Provider::YouTubeJs, kind, subject)).await;
        proof
    }
}

impl Fixture {
    pub async fn decision(&self, observation_id: i64, entity_kind: &str) -> String {
        self.scalar(
            "SELECT decision.name FROM source_observation_applications AS application
             JOIN source_observation_decisions AS decision ON decision.id = application.decision_id
             WHERE application.observation_id = $1
               AND application.entity_kind_id = (SELECT kind.id FROM source_observation_entity_kinds AS kind WHERE kind.name = $2)",
            &[&observation_id, &entity_kind],
        )
        .await
    }
}

pub async fn publish_on(
    pool: Pool,
    envelopes: Vec<Envelope>,
) -> Result<PublishResult, publish::Error> {
    let proof = envelopes[0].lease.clone();
    let output = RunOutput::new(envelopes, Duration::from_secs(1)).expect("run output");
    let prepared = Prepared::new(&proof, &output).expect("prepared publish");
    publish::Repository::new(pool, Duration::from_secs(30))
        .publish(&prepared, Terminal::Complete, Duration::from_secs(30))
        .await
}

impl Fixture {
    pub async fn consume_kinds(
        &self,
        consumer: &Consumer,
        kinds: &[ObservationKind],
    ) -> Vec<Error> {
        let batch = consumer
            .repository()
            .claim_batch(&claim_options(kinds), deadline())
            .await
            .expect("claim");
        let mut errors = Vec::new();
        for work in &batch.claims {
            if let Err(error) = consumer
                .consume_claim(&work.claim(&batch.consumer_name), deadline())
                .await
            {
                errors.push(error);
            }
        }
        errors
    }

    pub async fn move_lease(&self, base: &LeaseProof, epoch: i64, at: Timestamp) -> LeaseProof {
        let mut next = base.clone();
        next.fence_epoch = epoch - 1;
        self.advance_lease_to(&next, at).await
    }

    pub async fn queue_status(&self, observation_id: i64) -> Option<String> {
        self.admin()
            .await
            .query_opt(
                &Statement::asset(
                    "SELECT status FROM source_observation_queue WHERE observation_id = $1",
                ),
                &[&observation_id],
            )
            .await
            .expect("queue status")
            .map(|row| row.get(0))
    }

    pub async fn strings(&self, sql: &'static str, params: &[&(dyn ToSql + Sync)]) -> Vec<String> {
        self.admin()
            .await
            .query(&Statement::asset(sql), params)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"))
            .iter()
            .map(|row| row.get(0))
            .collect()
    }
}

pub fn shift(at: Timestamp, delta: Duration) -> Timestamp {
    Timestamp::new(at.get() + delta).expect("shift forward")
}

pub fn back(at: Timestamp, delta: Duration) -> Timestamp {
    Timestamp::new(at.get() - delta).expect("shift back")
}
