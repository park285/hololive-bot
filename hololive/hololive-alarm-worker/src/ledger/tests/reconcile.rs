use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_alarm_youtube::handoff::{Ledger, LedgerError, Reconciler, ReplyStatus, Settlement};
use hololive_alarm_youtube::kv::Kv;
use hololive_alarm_youtube::kv::memory::MemoryKv;
use hololive_shared::iris::Decision;
use iris_client::{Error as IrisError, ReplyStatusSnapshot};
use tokio_util::sync::CancellationToken;

use super::handoff::sent;
use super::support::{Fixture, broadcast, delivery};
use crate::ledger::{HandoffClaim, ReconcileError, Reconciled, Status, Unreleased};

const CLAIM_KEY: &str = "notified:claim:room-a:v1:0:live";
const OTHER_KEY: &str = "other";
const DUE: &str =
    "UPDATE alarm_dispatch_send_units SET handoff_next_check_at = now() - interval '1 second'
     WHERE handoff_next_check_at IS NOT NULL";
const SPENT: &str = "UPDATE alarm_dispatch_deliveries SET attempt_count = 2";
const RETRY_IN: &str = "SELECT count(*) FROM alarm_dispatch_deliveries
     WHERE status = 'retry' AND next_attempt_at BETWEEN now() + interval '4 seconds' AND now() + interval '6 seconds'";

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
    assert_eq!(fixture.status(id).await, Status::Sent.label());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_handoff_with_budget_reissues_after_the_attempt_backoff() {
    let fixture = Fixture::new().await;
    let id = handed_off(&fixture, &[CLAIM_KEY]).await;
    let kv = Arc::new(MemoryKv::default());
    assert_eq!(reconcile(&fixture, "failed", &kv).await, 1);
    assert_eq!(fixture.status(id).await, Status::Retry.label());
    assert_eq!(fixture.rows(RETRY_IN, &[]).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_handoff_without_budget_dead_letters_and_releases_claim_keys() {
    let fixture = Fixture::new().await;
    let id = handed_off(&fixture, &[CLAIM_KEY, OTHER_KEY]).await;
    fixture.exec(SPENT, &[]).await;
    let kv = Arc::new(MemoryKv::default());
    claimed_keys(&kv).await;
    assert_eq!(reconcile(&fixture, "failed", &kv).await, 1);
    assert_eq!(fixture.status(id).await, Status::Dlq.label());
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
    assert!(
        matches!(error, ReconcileError::Unreleased(Unreleased::Kv(_))),
        "{error}"
    );
    assert!(!error.rechecked());
    assert_eq!(fixture.status(id).await, Status::Dlq.label());
    kv.fail(false);
    assert_eq!(kv.value(CLAIM_KEY).as_deref(), Some("1"));
}
