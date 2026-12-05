use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use iris_client::{Error as IrisError, ReplyStatusSnapshot};
use tokio_util::sync::CancellationToken;

use super::handoff::sent;
use super::support::{Fixture, broadcast, delivery};
use crate::handoff::{Reconciler, ReplyStatus};
use crate::ledger::{Reconciled, Release, Status};

const CLAIM_KEY: &str = "notified:claim:room-a:v1:0:live";
const DUE: &str =
    "UPDATE alarm_dispatch_send_units SET handoff_next_check_at = now() - interval '1 second'
     WHERE handoff_next_check_at IS NOT NULL";
const SPENT: &str = "UPDATE alarm_dispatch_deliveries SET attempt_count = 2";

#[derive(Default)]
struct Keys(Mutex<Vec<String>>);

impl Release for Arc<Keys> {
    type Error = Infallible;

    fn release(&self, keys: Vec<String>) -> impl Future<Output = Result<(), Infallible>> + Send {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(keys);
        std::future::ready(Ok(()))
    }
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
    let snapshot = ReplyStatusSnapshot {
        request_id: "iris-1".to_owned(),
        state: state.to_owned(),
        ..ReplyStatusSnapshot::default()
    };
    Arc::new(Iris(HashMap::from([("iris-1".to_owned(), snapshot)])))
}

async fn reconcile(fixture: &Fixture, state: &str, keys: &Arc<Keys>) -> usize {
    fixture.exec(DUE, &[]).await;
    let ledger = Arc::new(Reconciled::new(fixture.store.clone(), Arc::clone(keys)));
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_completed_handoff_settles_the_send_unit_once() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture
        .lease_one(
            &worker,
            delivery("room-a", broadcast("v1", 5, "t"), &[CLAIM_KEY]),
        )
        .await;
    sent(&fixture, &worker, &leased).await;
    let keys = Arc::new(Keys::default());
    assert_eq!(reconcile(&fixture, "handoff_completed", &keys).await, 1);
    assert_eq!(reconcile(&fixture, "handoff_completed", &keys).await, 0);
    assert_eq!(
        fixture.status(leased.delivery.claim.id).await,
        Status::Sent.label()
    );
    assert_eq!(
        *keys.0.lock().unwrap_or_else(PoisonError::into_inner),
        Vec::<String>::new()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_handoff_without_budget_dead_letters_and_releases_claim_keys() {
    let fixture = Fixture::new().await;
    let worker = fixture.store.worker("worker-a");
    let leased = fixture
        .lease_one(
            &worker,
            delivery("room-a", broadcast("v1", 5, "t"), &[CLAIM_KEY, "other"]),
        )
        .await;
    sent(&fixture, &worker, &leased).await;
    fixture.exec(SPENT, &[]).await;
    let keys = Arc::new(Keys::default());
    assert_eq!(reconcile(&fixture, "failed", &keys).await, 1);
    assert_eq!(
        fixture.status(leased.delivery.claim.id).await,
        Status::Dlq.label()
    );
    assert_eq!(
        *keys.0.lock().unwrap_or_else(PoisonError::into_inner),
        [CLAIM_KEY]
    );
}
