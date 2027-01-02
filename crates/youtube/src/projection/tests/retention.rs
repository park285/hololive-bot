use crate::projection::model::TargetSpec;
use std::assert_matches;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::sourceobservation::ObservationKind;

use super::super::{Error, Retainer, RetentionRequest, RetentionResult};
use super::support::{
    CHANNEL_A, Fixture, Static, deadline, must_refresh, projection_now, reason, target,
};

const DAY: Duration = Duration::from_hours(24);

fn request(days_after: u32, batch_size: usize) -> RetentionRequest {
    RetentionRequest {
        now: projection_now() + DAY * days_after,
        age: DAY,
        batch_size,
    }
}

async fn retain(f: &Fixture, request: RetentionRequest) -> RetentionResult {
    Retainer::new(f.runtime.clone())
        .retain(request, deadline())
        .await
        .expect("retain")
}

fn community(priority: i16) -> TargetSpec {
    target(
        CHANNEL_A,
        ObservationKind::CommunityPage,
        priority,
        Duration::from_mins(1),
    )
}

#[tokio::test]
async fn retain_deletes_only_unlocked_retired_projection_state() {
    let f = Fixture::new().await;
    let mut refresher = f.refresher(Duration::from_hours(1));
    let mut spec = community(50);
    let first = must_refresh(
        &mut refresher,
        &Static::new(&[spec.clone()], &[]),
        projection_now(),
    )
    .await;
    spec.poll_interval = Duration::from_mins(2);
    let second = must_refresh(
        &mut refresher,
        &Static::new(&[spec.clone()], &[]),
        projection_now() + Duration::from_mins(30),
    )
    .await;
    spec.poll_interval = Duration::from_mins(3);
    let current = must_refresh(
        &mut refresher,
        &Static::new(&[spec], &[]),
        projection_now() + Duration::from_hours(1),
    )
    .await;
    f.insert_lease("retired-idle", first.generation, None).await;
    f.insert_lease(
        "retired-active",
        second.generation,
        Some(SystemTime::now() + DAY * 7),
    )
    .await;
    let result = retain(&f, request(4, 100)).await;
    assert_eq!(
        (result.leases_deleted, result.generations_deleted),
        (1, 1),
        "{result:?}"
    );
    assert!(!f.generation_exists(first.generation).await);
    assert_eq!(f.status(second.generation).await, "RETIRED");
    assert_eq!(f.status(current.generation).await, "CURRENT");
}

#[tokio::test]
async fn retain_rejects_invalid_requests() {
    let f = Fixture::new().await;
    let retainer = Retainer::new(f.runtime.clone());
    for invalid in [
        RetentionRequest {
            age: Duration::ZERO,
            ..request(1, 1)
        },
        request(1, 0),
        request(1, 1001),
    ] {
        let error = retainer
            .retain(invalid, deadline())
            .await
            .expect_err("invalid");
        assert_matches!(error, Error::RetentionRequest, "{error:?}");
    }
    retainer
        .retain(request(1, 1000), deadline())
        .await
        .expect("upper bound");
}

#[tokio::test]
async fn retain_bounds_rows_within_one_large_retired_generation() {
    let f = Fixture::new().await;
    let mut refresher = f.refresher(Duration::from_hours(1));
    let old = target(
        "retention:old",
        ObservationKind::CommunityPage,
        50,
        Duration::from_mins(1),
    );
    let second = target(
        "retention:second",
        ObservationKind::CommunityPage,
        50,
        Duration::from_mins(1),
    );
    let reasons: Vec<_> = (0..27)
        .map(|index| reason(&old, "retention_test", &format!("room-{index:03}")))
        .collect();
    let retired = must_refresh(
        &mut refresher,
        &Static::new(&[old.clone(), second], &reasons),
        projection_now(),
    )
    .await;
    let mut current_target = old;
    current_target.priority += 1;
    let current = must_refresh(
        &mut refresher,
        &Static::new(&[current_target], &[]),
        projection_now() + Duration::from_mins(1),
    )
    .await;
    let young = retain(&f, request(1, 4)).await;
    assert_eq!(
        (
            young.reasons_deleted,
            young.targets_deleted,
            young.generations_deleted
        ),
        (0, 0, 0)
    );
    let tick = bounded_ticks(&f).await;
    assert!(tick >= 6, "large generation deleted at tick {tick}");
    assert!(!f.generation_exists(retired.generation).await);
    assert_eq!(f.status(current.generation).await, "CURRENT");
    assert_eq!(f.target_count(current.generation).await, 1);
}

async fn bounded_ticks(f: &Fixture) -> usize {
    for tick in 0..12 {
        let result = retain(f, request(4, 4)).await;
        assert!(
            result.reasons_deleted + result.targets_deleted <= 4 && result.generations_deleted <= 1,
            "{result:?}"
        );
        if tick == 0 {
            assert_eq!(
                (
                    result.reasons_deleted,
                    result.targets_deleted,
                    result.generations_deleted
                ),
                (4, 0, 0)
            );
        }
        if result.generations_deleted == 1 {
            return tick;
        }
    }
    panic!("bounded cleanup never removed the empty retired generation");
}

const LOCK_GENERATION: Statement = Statement::asset(
    "SELECT generation FROM youtube_collection_projection_generations WHERE generation = $1 FOR UPDATE",
);
const RACING_LEASE: Statement = Statement::asset(
    "INSERT INTO youtube_collection_job_leases (
         job_key, provider, job_class, collection_job_kind, subject_key,
         projection_generation, poll_interval_ms, slot_state, scheduled_for, next_due_at,
         owner_instance, lease_expires_at
     ) VALUES ('retention-racing-lease', 'youtubejs', 'SUBJECT', 'youtubejs_community',
               'retention:lease', $1, 60000, 'ACTIVE', $2, $2, 'collector-a', $3)",
);

#[tokio::test]
async fn retain_does_not_delete_generation_across_concurrent_lease_insertion() {
    let f = Fixture::new().await;
    let mut refresher = f.refresher(Duration::from_hours(1));
    let mut spec = target(
        "retention:lease",
        ObservationKind::CommunityPage,
        50,
        Duration::from_mins(1),
    );
    let retired = must_refresh(
        &mut refresher,
        &Static::new(&[spec.clone()], &[]),
        projection_now(),
    )
    .await;
    spec.priority += 1;
    must_refresh(
        &mut refresher,
        &Static::new(&[spec], &[]),
        projection_now() + Duration::from_mins(1),
    )
    .await;
    let mut lease = f.db.pool().acquire().await.expect("admin");
    let tx = lease.transaction().await.expect("tx");
    tx.execute(&LOCK_GENERATION, &[&retired.generation])
        .await
        .expect("lock");
    let locked = retain(&f, request(4, 4)).await;
    assert_eq!(
        locked,
        RetentionResult::default(),
        "touched a locked generation"
    );
    let expires = SystemTime::now() + DAY * 7;
    tx.execute(
        &RACING_LEASE,
        &[&retired.generation, &projection_now(), &expires],
    )
    .await
    .expect("lease");
    tx.commit().await.expect("commit");
    let held = retain(&f, request(4, 4)).await;
    assert_eq!(
        (held.generations_deleted, held.targets_deleted),
        (0, 0),
        "{held:?}"
    );
    assert_eq!(f.status(retired.generation).await, "RETIRED");
}
