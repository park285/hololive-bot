use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use hololive_shared::health::Health;
use hololive_shared::postgres::{Pool, Querier};
use tokio::time::Instant;

use super::super::Plane;
use super::super::metrics::{Metrics, QueueObservation};
use super::super::store::Postgres;
use super::exposition::{exposition, sample};
use super::fake::{Fake, FakeProjector, harness, on, work};
use super::support::{config, database};

const THROTTLE: Duration = Duration::from_secs(30);

fn start() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_hours(496_464)
}

#[test]
fn collection_observation_throttle_skips_within_the_interval() {
    let harness = harness(Fake::default());
    let acquire = |at| harness.supervisor.acquire_collection_observation(at);
    let start = start();
    let admitted = [
        acquire(start),
        acquire(start + THROTTLE - Duration::from_millis(1)),
        acquire(start + THROTTLE),
        acquire(start + THROTTLE + Duration::from_secs(1)),
    ];
    assert_eq!(admitted, [true, false, true, false]);
}

#[test]
fn collection_observation_throttle_recovers_from_a_backward_clock_step() {
    let harness = harness(Fake::default());
    let acquire = |at| harness.supervisor.acquire_collection_observation(at);
    assert!(acquire(start()));
    assert!(acquire(start() - Duration::from_hours(1)));
}

#[test]
fn collection_observation_throttle_admits_one_concurrent_observer() {
    let harness = harness(Fake::default());
    let admitted = AtomicUsize::new(0);
    let observe = || {
        if harness.supervisor.acquire_collection_observation(start()) {
            admitted.fetch_add(1, Ordering::SeqCst);
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..16 {
            scope.spawn(observe);
        }
    });
    assert_eq!(admitted.load(Ordering::SeqCst), 1);
}

const GAUGES: [&str; 5] = [
    "hololive_youtube_plane_pending_queue",
    "hololive_youtube_plane_processing_queue",
    "hololive_youtube_plane_queue_oldest_age_seconds",
    "hololive_youtube_plane_queue_snapshot_success",
    "hololive_youtube_plane_queue_snapshot_last_success_timestamp_seconds",
];

fn gauges(metrics: &Metrics) -> [Option<f64>; 5] {
    let text = exposition(|families| metrics.export(families));
    GAUGES.map(|name| sample(&text, name))
}

#[test]
fn queue_observation_failure_keeps_last_values_and_lowers_success() {
    let metrics = Metrics::default();
    let observed_at = SystemTime::UNIX_EPOCH + Duration::from_hours(497_760);
    let observed = QueueObservation {
        pending: 4,
        processing: 1,
        oldest_age_seconds: 40.0,
        dead_letter: false,
    };
    metrics.queue(Some(observed), observed_at);
    let first = gauges(&metrics);
    metrics.queue(None, observed_at + Duration::from_mins(1));
    let failed = gauges(&metrics);
    let recovered = observed_at + Duration::from_mins(2);
    metrics.queue(Some(QueueObservation::default()), recovered);
    let at = |time: SystemTime| {
        let seconds = time
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("epoch")
            .as_secs();
        Some(f64::from(u32::try_from(seconds).expect("seconds")))
    };
    assert_eq!(
        first,
        [Some(4.0), Some(1.0), Some(40.0), Some(1.0), at(observed_at)]
    );
    assert_eq!(
        failed,
        [Some(4.0), Some(1.0), Some(40.0), Some(0.0), at(observed_at)]
    );
    assert_eq!(
        gauges(&metrics),
        [Some(0.0), Some(0.0), Some(0.0), Some(1.0), at(recovered)]
    );
}

#[tokio::test]
async fn claim_delivery_does_not_wait_for_queue_observation() {
    let consumed = Arc::new(AtomicUsize::new(0));
    let (delivered, counted) = (Arc::new(tokio::sync::Notify::new()), Arc::clone(&consumed));
    let signal = Arc::clone(&delivered);
    let fake = Fake {
        claim: on(|()| std::future::ready(Ok(vec![work(1, "ab", "UC")]))),
        consume: on(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            signal.notify_one();
            std::future::ready(Ok(()))
        }),
        queue: on(|()| std::future::pending()),
        ..Fake::default()
    };
    let started = harness(fake).spawn();
    tokio::time::timeout(Duration::from_secs(5), delivered.notified())
        .await
        .expect("claim delivered while queue observation stalls");
    let result = started.stop().await;
    assert!(consumed.load(Ordering::SeqCst) >= 1);
    assert!(result.is_ok(), "{result:?}");
}

fn plane(pool: Pool) -> Plane<Postgres, FakeProjector> {
    let config = config();
    let store = Postgres::new(pool, &config, None);
    Plane::new(
        store,
        FakeProjector::default(),
        config,
        Arc::new(Health::new("test")),
    )
}

#[tokio::test]
async fn queue_observation_stays_within_its_budget_while_the_queue_is_locked() {
    let (db, pool) = database().await;
    let mut holder = db.pool().acquire().await.expect("holder");
    let locked = holder.transaction().await.expect("tx");
    locked
        .batch_execute("LOCK TABLE source_observation_queue IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("lock");
    let plane = plane(pool);
    plane
        .supervisor
        .acquire_collection_observation(SystemTime::now());
    let started = Instant::now();
    plane.supervisor.observe_queue().await;
    let elapsed = started.elapsed();
    let success = gauges(&plane.supervisor.shared.metrics)[3];
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
    assert_eq!(success, Some(0.0));
}

#[tokio::test]
async fn queue_observation_clears_a_resolved_dead_letter_backlog() {
    let (_db, pool) = database().await;
    let plane = plane(pool);
    plane.supervisor.shared.mark_dead_lettered();
    plane.supervisor.observe_queue().await;
    assert!(!plane.supervisor.shared.degraded());
}

const STORED_DEAD_LETTER: &str = "WITH payload AS (
    INSERT INTO source_observation_payloads(observation_kind,schema_version,canonical_profile,payload_sha256,payload)
    VALUES ('community_page',1,'source-observation-canonical-json-v1',decode(repeat('b',64),'hex'),'{}') RETURNING id
), observation AS (
    INSERT INTO source_observations(provider_id,observation_kind_id,subject_key,observation_key,schema_version,contract_generation,
        scheduled_for,observed_at,received_at,scope_sha256,completeness_id,continuity_id,payload_id,evidence_sha256,
        provenance_id,fence_epoch,projection_generation)
    SELECT (SELECT id FROM source_observation_providers WHERE name = 'youtubejs'),(SELECT id FROM source_observation_kinds WHERE name = 'community_page'),'dead-letter',sha256('dead-letter'::bytea),1,1,now(),now(),now(),
        decode(repeat('a',64),'hex'),(SELECT id FROM source_observation_completeness_values WHERE name = 'COMPLETE'),(SELECT id FROM source_observation_continuity_values WHERE name = 'CONTIGUOUS'),payload.id,decode(repeat('c',64),'hex'),
        source_observation_provenance_id('dead-letter','dbtest','community_page'),1,1 FROM payload RETURNING id
) INSERT INTO source_observation_queue(observation_id,status,dead_lettered_at,last_error_code)
SELECT id,'DEAD_LETTER',now(),'test_dead_letter' FROM observation";

#[tokio::test]
async fn queue_observation_raises_degraded_for_a_stored_dead_letter() {
    let (db, pool) = database().await;
    let admin = db.pool().acquire().await.expect("admin");
    admin.batch_execute(STORED_DEAD_LETTER).await.expect("seed");
    let plane = plane(pool);
    let before = plane.supervisor.shared.degraded();
    plane.supervisor.observe_queue().await;
    assert!(!before);
    assert!(plane.supervisor.shared.degraded());
}
