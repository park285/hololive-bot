use std::time::{Instant, SystemTime};

use hololive_shared::postgres::{Pool, Querier, Statement};

use super::fake::{Fake, harness, on};
use super::support::database;
use crate::youtube::targetprojection::Retainer;

const GENERATION: Statement = Statement::asset(
    "INSERT INTO youtube_collection_projection_generations(status,row_count,projection_sha256,valid_until,activated_at)
    VALUES ($1,600,repeat('a',64),statement_timestamp()-INTERVAL '8 days',statement_timestamp()-INTERVAL '9 days') RETURNING generation",
);

const TARGETS: Statement = Statement::asset(
    "INSERT INTO youtube_collection_targets(projection_generation,subject_key,observation_kind,priority,poll_interval_ms,enabled)
    SELECT $1,'capacity:'||n,'community_page',50,60000,true
    FROM generate_series(1,600) n",
);

const REASONS: Statement = Statement::asset(
    "INSERT INTO youtube_collection_target_reasons(projection_generation,subject_key,observation_kind,reason_kind,reason_key)
    SELECT $1,'capacity:'||n,'community_page','notification_target','capacity:'||n
    FROM generate_series(1,600) n",
);

const PROTECTED_LEASE: Statement = Statement::asset(
    "INSERT INTO youtube_collection_job_leases(job_key,provider,job_class,collection_job_kind,subject_key,
        projection_generation,poll_interval_ms,slot_state,scheduled_for,next_due_at,owner_instance,lease_expires_at)
    VALUES ('capacity:protected','youtubejs','SUBJECT','youtubejs_community','capacity:1',
        $1,60000,'ACTIVE',statement_timestamp(),statement_timestamp(),'capacity-collector',statement_timestamp()+INTERVAL '1 hour')",
);

const GENERATIONS: Statement =
    Statement::asset("SELECT count(*) FROM youtube_collection_projection_generations");

const CHILDREN: Statement = Statement::asset(
    "SELECT (SELECT count(*) FROM youtube_collection_targets WHERE projection_generation=$1),
            (SELECT count(*) FROM youtube_collection_target_reasons WHERE projection_generation=$1)",
);

async fn seed_generations(admin: &Pool) -> Vec<i64> {
    let lease = admin.acquire().await.expect("admin");
    let mut generations = Vec::with_capacity(18);
    for index in 0..18 {
        let status = if index == 17 { "CURRENT" } else { "RETIRED" };
        let generation: i64 = lease
            .query_one(&GENERATION, &[&status])
            .await
            .expect("generation")
            .get(0);
        lease
            .execute(&TARGETS, &[&generation])
            .await
            .expect("targets");
        lease
            .execute(&REASONS, &[&generation])
            .await
            .expect("reasons");
        generations.push(generation);
    }
    lease
        .execute(&PROTECTED_LEASE, &[&generations[16]])
        .await
        .expect("protected lease");
    generations
}

fn retaining(pool: Pool) -> Fake {
    let retainer = Retainer::new(pool);
    Fake {
        retain_projection: on(move |(request, deadline): (_, Instant)| {
            let retainer = retainer.clone();
            async move { retainer.retain(request, deadline).await }
        }),
        ..Fake::default()
    }
}

#[tokio::test]
async fn projection_retention_catches_up_with_observed_generation_volume() {
    let (db, pool) = database().await;
    let admin = db.pool();
    let generations = seed_generations(admin).await;
    let harness = harness(retaining(pool));
    let started = Instant::now();
    let fault = harness
        .supervisor
        .retain_projections(SystemTime::now())
        .await;
    let elapsed = started.elapsed();
    assert!(fault.is_none(), "{fault:?} after {elapsed:?}");
    let lease = admin.acquire().await.expect("admin");
    let remaining: i64 = lease
        .query_one(&GENERATIONS, &[])
        .await
        .expect("generations")
        .get(0);
    assert_eq!(
        remaining, 2,
        "expired generations must drain while CURRENT and leased generations survive"
    );
    for generation in &generations[16..] {
        let row = lease
            .query_one(&CHILDREN, &[generation])
            .await
            .expect("children");
        let children: (i64, i64) = (row.get(0), row.get(1));
        assert_eq!(children, (600, 600), "generation {generation}");
    }
}
