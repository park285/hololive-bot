use std::assert_matches;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_store::iris::Decision;
use iris_client::{Error as IrisError, ReplyStatusSnapshot};
use tokio_util::sync::CancellationToken;

use super::handoff::sent;
use super::support::{Fixture, broadcast, delivery};
use crate::handoff::{Disposition, Ledger, LedgerError, Reconciler, ReplyStatus, Settlement};
use crate::kv::Kv;
use crate::kv::memory::MemoryKv;
use crate::ledger::{
    Action, Error, HandoffClaim, Miss, Reason, ReconcileError, Reconciled, RowMiss, Status,
    Unreleased,
};

const CLAIM_KEY: &str = "notified:claim:room-a:v1:0:live";
const OTHER_KEY: &str = "other";
const DUE: &str =
    "UPDATE alarm_dispatch_send_units SET handoff_next_check_at = now() - interval '1 second'
     WHERE handoff_next_check_at IS NOT NULL";
const SPENT: &str = "UPDATE alarm_dispatch_deliveries SET attempt_count = 2";
const RETRY_IN: &str = "SELECT next_attempt_at - updated_at = $2::BIGINT * interval '1 second'
     FROM alarm_dispatch_deliveries WHERE id = $1";

#[test]
fn a_closed_dispatch_check_is_terminal_but_a_replaced_token_is_not() {
    let miss = |reason| Miss {
        action: Action::HandoffReissue,
        expected: 1,
        applied: 0,
        rows: vec![RowMiss {
            id: 1,
            reason,
            status: Some(Status::Sent),
        }],
        release: Vec::new(),
    };
    let closed = ReconcileError::from(Error::CheckClosed(miss(Reason::MembershipChanged)));
    let stale = ReconcileError::from(Error::Fence(miss(Reason::VersionChanged)));
    assert_eq!(closed.disposition(), Disposition::CheckClosed);
    assert_eq!(stale.disposition(), Disposition::Recheck);
}

struct Iris(HashMap<String, ReplyStatusSnapshot>);

impl ReplyStatus for Iris {
    async fn reply_status(&self, request_id: &str) -> Result<ReplyStatusSnapshot, IrisError> {
        match self.0.get(request_id) {
            Some(snapshot) => Ok(snapshot.clone()),
            None => std::future::pending().await,
        }
    }
}

fn iris(state: &str) -> Arc<Iris> {
    let mut snapshot = ReplyStatusSnapshot::default();
    snapshot.request_id = "iris-1".to_owned();
    snapshot.state = state.into();
    Arc::new(Iris(HashMap::from([("iris-1".to_owned(), snapshot)])))
}

async fn handed_off(fixture: &Fixture, keys: &[&str]) -> i64 {
    let worker = fixture.store.worker("worker-a");
    let leased = fixture
        .lease_one(&worker, delivery("room-a", broadcast("v1", 5, "t"), keys))
        .await;
    sent(fixture, &worker, &leased).await;
    leased.delivery.claim.id
}

async fn claimed_keys(kv: &Arc<MemoryKv>) {
    let ttl = Duration::from_hours(1);
    for key in [CLAIM_KEY, OTHER_KEY] {
        kv.set(key, "1", ttl).await.expect("seed key");
    }
}

async fn reconcile(fixture: &Fixture, state: &str, kv: &Arc<MemoryKv>) -> usize {
    fixture.exec(DUE, &[]).await;
    let ledger = Arc::new(Reconciled::new(fixture.store.clone(), Arc::clone(kv)));
    let reconciler = Reconciler::new(
        ledger,
        iris(state),
        Duration::from_hours(1),
        Duration::from_secs(1),
    );
    reconciler
        .run_once(&CancellationToken::new())
        .await
        .expect("reconcile once")
}

async fn claim(fixture: &Fixture, ledger: &Reconciled<MemoryKv>) -> HandoffClaim {
    fixture.exec(DUE, &[]).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut claims = ledger
        .claim_due(10, Duration::from_secs(30), deadline)
        .await
        .expect("claim due");
    assert_eq!(claims.len(), 1);
    claims.remove(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_completed_handoff_settles_the_send_unit_once() {
    let fixture = Fixture::new().await;
    let id = handed_off(&fixture, &[CLAIM_KEY]).await;
    let kv = Arc::new(MemoryKv::default());
    assert_eq!(reconcile(&fixture, "handoff_completed", &kv).await, 1);
    assert_eq!(reconcile(&fixture, "handoff_completed", &kv).await, 0);
    assert_eq!(fixture.status(id).await, Status::Sent.into_str());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_handoff_with_budget_reissues_after_the_attempt_backoff() {
    for (attempt, seconds) in [(0_i32, 5_i64), (1, 10)] {
        let fixture = Fixture::new().await;
        let id = handed_off(&fixture, &[CLAIM_KEY]).await;
        fixture
            .exec(
                "UPDATE alarm_dispatch_deliveries SET attempt_count = $2 WHERE id = $1",
                &[&id, &attempt],
            )
            .await;
        let kv = Arc::new(MemoryKv::default());
        assert_eq!(reconcile(&fixture, "failed", &kv).await, 1);
        assert_eq!(fixture.status(id).await, Status::Retry.into_str());
        let retry = fixture.rows(RETRY_IN, &[&id, &seconds]).await;
        assert!(retry[0].get::<_, bool>(0), "attempt {attempt}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_handoff_without_budget_dead_letters_and_releases_claim_keys() {
    let fixture = Fixture::new().await;
    let id = handed_off(&fixture, &[CLAIM_KEY, OTHER_KEY]).await;
    fixture.exec(SPENT, &[]).await;
    let kv = Arc::new(MemoryKv::default());
    claimed_keys(&kv).await;
    assert_eq!(reconcile(&fixture, "failed", &kv).await, 1);
    assert_eq!(fixture.status(id).await, Status::Dlq.into_str());
    assert_eq!(kv.value(CLAIM_KEY), None);
    assert_eq!(kv.value(OTHER_KEY).as_deref(), Some("1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreleased_claim_key_is_reported_without_a_recheck() {
    let fixture = Fixture::new().await;
    let id = handed_off(&fixture, &[CLAIM_KEY]).await;
    fixture.exec(SPENT, &[]).await;
    let kv = Arc::new(MemoryKv::default());
    claimed_keys(&kv).await;
    let ledger = Reconciled::new(fixture.store.clone(), Arc::clone(&kv));
    let claim = claim(&fixture, &ledger).await;
    kv.fail(true);
    let settlement = Settlement {
        decision: &Decision::Exhausted,
        step: Duration::from_secs(1),
        horizon: Duration::from_hours(1),
        deadline: Instant::now() + Duration::from_secs(5),
    };
    let error = ledger
        .settle(&claim, settlement)
        .await
        .expect_err("release fails");
    assert_matches!(
        error,
        ReconcileError::Unreleased(Unreleased::Kv(_)),
        "{error}"
    );
    assert_eq!(error.disposition(), Disposition::Failed);
    assert_eq!(fixture.status(id).await, Status::Dlq.into_str());
    kv.fail(false);
    assert_eq!(kv.value(CLAIM_KEY).as_deref(), Some("1"));
}
