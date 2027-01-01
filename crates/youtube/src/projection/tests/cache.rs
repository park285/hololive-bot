use crate::projection::builder::Builder;
use crate::projection::model::Projection;
use crate::projection::model::TargetReason;
use std::assert_matches;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Pool, Querier, Statement, Tx};
use hololive_shared::panicguard;

use super::super::refresh::ReasonsCache;
use super::super::store::Current;
use super::super::{Error, Refresher};
use super::support::{
    Fixture, Static, capacity_targets, chain, deadline, must_refresh, projection_now,
};

const HOUR: Duration = Duration::from_hours(1);

fn at(seconds: u64) -> SystemTime {
    projection_now() + Duration::from_secs(seconds)
}

#[test]
fn cache_matches_only_confirmed_generation_version_and_hash() {
    let cache = ReasonsCache {
        generation: 7,
        version: "v1".to_owned(),
        hash: [1; 32],
    };
    let current = |generation, version: &str| Current {
        generation,
        row_count: 1,
        sha256: String::new(),
        version: version.to_owned(),
    };
    assert!(cache.matches(&current(7, "v1"), &[1; 32]));
    assert!(!cache.matches(&current(8, "v1"), &[1; 32]));
    assert!(!cache.matches(&current(7, "v2"), &[1; 32]));
    assert!(!cache.matches(&current(7, "v1"), &[2; 32]));
    let unversioned = ReasonsCache {
        version: String::new(),
        ..cache
    };
    assert!(!unversioned.matches(&current(7, ""), &[1; 32]));
}

#[tokio::test]
async fn reasons_cache_skips_only_confirmed_generation_and_reasons() {
    let f = Fixture::new().await;
    let mut refresher = f.refresher(HOUR);
    let (mut targets, mut reasons) = capacity_targets(2);
    let first = must_refresh(&mut refresher, &Static::new(&targets, &reasons), at(0)).await;
    assert!(refresher.cached_reasons().is_some());
    let reordered = Static::new(
        &targets,
        &[reasons[1].clone(), reasons[0].clone(), reasons[1].clone()],
    );
    assert!(!f.reasons_reloaded(&mut refresher, &reordered, at(1)).await);
    reasons[0].reason_key = "updated".to_owned();
    assert!(
        f.reasons_reloaded(&mut refresher, &Static::new(&targets, &reasons), at(2))
            .await
    );
    assert_eq!(f.stored_reasons(first.generation).await.len(), 2);
    assert!(
        f.stored_reasons(first.generation)
            .await
            .contains(&reasons[0])
    );
    assert_eq!(f.eligibility(first.generation).await, 1);
    assert!(
        !f.reasons_reloaded(&mut refresher, &Static::new(&targets, &reasons), at(3))
            .await
    );
    assert!(
        f.reasons_reloaded(&mut refresher, &Static::new(&targets, &[]), at(4))
            .await
    );
    assert_eq!(
        f.stored_reasons(first.generation).await,
        Vec::<TargetReason>::new()
    );
    assert!(
        !f.reasons_reloaded(&mut refresher, &Static::new(&targets, &[]), at(5))
            .await
    );
    targets[0].priority += 1;
    let rotated = must_refresh(&mut refresher, &Static::new(&targets, &[]), at(6)).await;
    assert_ne!(rotated.generation, first.generation);
    assert!(
        !f.reasons_reloaded(&mut refresher, &Static::new(&targets, &[]), at(7))
            .await
    );
}

#[tokio::test]
async fn reasons_cache_invalidates_after_foreign_refresher_at_same_clock() {
    let f = Fixture::new().await;
    let (mut refresher, mut other) = (f.refresher(HOUR), f.refresher(HOUR));
    let (targets, reasons) = capacity_targets(1);
    let input = Static::new(&targets, &reasons);
    let first = must_refresh(&mut refresher, &input, at(0)).await;
    let mut foreign_reasons = reasons.clone();
    foreign_reasons[0].reason_key = "other writer".to_owned();
    let foreign = Static::new(&targets, &foreign_reasons);
    let got = must_refresh(&mut other, &foreign, at(0)).await;
    assert_eq!(got.generation, first.generation);
    assert_eq!(f.refreshed_at(first.generation).await, Some(at(0)));
    assert_eq!(f.stored_reasons(first.generation).await, foreign_reasons);
    assert!(
        f.reasons_reloaded(&mut refresher, &input, at(0)).await,
        "clock alone cannot validate"
    );
    assert_eq!(f.stored_reasons(first.generation).await, reasons);
    assert_eq!(f.eligibility(first.generation).await, 1);
    assert!(!f.reasons_reloaded(&mut refresher, &input, at(0)).await);
    let mut rotated_targets = targets.clone();
    rotated_targets[0].priority += 1;
    must_refresh(
        &mut other,
        &Static::new(&rotated_targets, &foreign_reasons),
        at(0),
    )
    .await;
    let restored = must_refresh(&mut other, &foreign, at(0)).await;
    assert_ne!(restored.generation, first.generation);
    assert!(
        f.reasons_reloaded(&mut refresher, &input, at(0)).await,
        "same hash on another generation"
    );
    assert_eq!(f.stored_reasons(restored.generation).await, reasons);
}

#[derive(Clone, Copy, Debug)]
enum Failure {
    Statement,
    Commit,
    Connection,
    Panic,
}

struct Broken {
    failure: Failure,
    admin: Pool,
}

const BACKEND: Statement = Statement::asset("SELECT pg_backend_pid()");
const TERMINATE: Statement = Statement::asset("SELECT pg_terminate_backend($1)");

impl Builder for Broken {
    async fn build(&self, tx: &Tx<'_>, _: SystemTime) -> Result<Projection, Error> {
        assert_matches!(self.failure, Failure::Connection, "injected builder panic");
        let pid: i32 = tx
            .query_one(&BACKEND, &[])
            .await
            .map_err(Error::query("backend"))?
            .get(0);
        let admin = self.admin.acquire().await.map_err(Error::query("admin"))?;
        admin
            .execute(&TERMINATE, &[&pid])
            .await
            .map_err(Error::query("terminate"))?;
        Ok(Projection::default())
    }
}

const REJECT_FUNCTION: &str =
    "CREATE FUNCTION reject_cached_reason_test() RETURNS trigger LANGUAGE plpgsql AS $$
     BEGIN RAISE EXCEPTION 'injected cached reason failure'; END; $$";
const REJECT_AT_INSERT: &str =
    "CREATE TRIGGER reject_cached_reason_test BEFORE INSERT ON youtube_collection_target_reasons
     FOR EACH ROW EXECUTE FUNCTION reject_cached_reason_test()";
const REJECT_AT_COMMIT: &str = "CREATE CONSTRAINT TRIGGER reject_cached_reason_test AFTER INSERT ON youtube_collection_target_reasons
     DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION reject_cached_reason_test()";

async fn fail_with_trigger(
    f: &Fixture,
    refresher: &mut Refresher,
    failed: &Static,
    trigger: &str,
) -> Error {
    f.batch(REJECT_FUNCTION).await;
    f.batch(trigger).await;
    let error = refresher
        .refresh(failed, at(1), deadline())
        .await
        .expect_err("trigger");
    assert!(
        chain(&error).contains("injected cached reason failure"),
        "{}",
        chain(&error)
    );
    f.batch("DROP TRIGGER reject_cached_reason_test ON youtube_collection_target_reasons")
        .await;
    error
}

async fn inject(f: &Fixture, refresher: &mut Refresher, failure: Failure, failed: &Static) {
    let broken = Broken {
        failure,
        admin: f.db.pool().clone(),
    };
    match failure {
        Failure::Statement => drop(fail_with_trigger(f, refresher, failed, REJECT_AT_INSERT).await),
        Failure::Commit => {
            let error = fail_with_trigger(f, refresher, failed, REJECT_AT_COMMIT).await;
            assert_eq!(
                error.to_string(),
                "refresh youtube target projection: commit"
            );
        }
        Failure::Connection => {
            refresher
                .refresh(&broken, at(1), deadline())
                .await
                .expect_err("terminated");
        }
        Failure::Panic => {
            let caught = Box::pin(panicguard::guard(
                "refresh",
                refresher.refresh(&broken, at(1), deadline()),
            ))
            .await;
            assert!(caught.is_err(), "builder panic must surface");
        }
    }
}

#[tokio::test]
async fn reasons_cache_discards_failed_commit_and_rollback() {
    for failure in [
        Failure::Statement,
        Failure::Commit,
        Failure::Connection,
        Failure::Panic,
    ] {
        let f = Fixture::new().await;
        let mut refresher = f.refresher(HOUR);
        let (targets, reasons) = capacity_targets(1);
        let input = Static::new(&targets, &reasons);
        let first = must_refresh(&mut refresher, &input, at(0)).await;
        let before = f.tuples().await;
        let mut failed = input.clone();
        failed.targets[0].not_before = Some(at(60));
        failed.reasons[0].reason_key = "uncommitted".to_owned();
        Box::pin(inject(&f, &mut refresher, failure, &failed)).await;
        assert_eq!(f.tuples().await, before, "{failure:?} published changes");
        assert!(
            refresher.cached_reasons().is_none(),
            "{failure:?} kept the cache"
        );
        assert!(
            f.reasons_reloaded(&mut refresher, &input, at(2)).await,
            "{failure:?}"
        );
        assert_eq!(f.stored_reasons(first.generation).await, reasons);
        assert_eq!(f.eligibility(first.generation).await, 1);
        must_refresh(&mut refresher, &failed, at(3)).await;
        assert_eq!(f.stored_reasons(first.generation).await, failed.reasons);
        assert_eq!(f.eligibility(first.generation).await, 2);
    }
}

#[tokio::test]
async fn reasons_cache_build_failure_forces_reconfirmation() {
    let f = Fixture::new().await;
    let mut refresher = f.refresher(HOUR);
    let (targets, reasons) = capacity_targets(1);
    let input = Static::new(&targets, &reasons);
    must_refresh(&mut refresher, &input, at(0)).await;
    refresher
        .refresh(&Static::failing("input unavailable"), at(0), deadline())
        .await
        .expect_err("input");
    assert!(f.reasons_reloaded(&mut refresher, &input, at(0)).await);
}
