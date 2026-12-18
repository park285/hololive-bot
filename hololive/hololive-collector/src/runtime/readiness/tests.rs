mod probe;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_collector_core::collecterr::CollectError;
use tokio::time::Instant;

use super::{BoundedCount, HelperHealth, Probe, QueueStore, SchedulerView};
use crate::runtime::{HandoffRow, SchedulerSnapshot, SchedulerState, Tracker};

pub struct View(pub SchedulerState);

impl SchedulerView for View {
    fn snapshot(&self) -> SchedulerSnapshot {
        SchedulerSnapshot {
            state: self.0,
            queue_depth: 0,
            queue_capacity: 16,
            discovered: 6,
            queue_full: false,
            discovery_truncated: false,
            oldest_queue_age: Duration::ZERO,
        }
    }
}

#[derive(Default)]
pub struct Stub {
    pub exited: bool,
    pub stall: Option<Duration>,
}

impl HelperHealth for Stub {
    fn exited(&self) -> bool {
        self.exited
    }

    async fn healthy(&self) -> Result<(), CollectError> {
        if let Some(stall) = self.stall {
            tokio::time::sleep(stall).await;
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Store {
    pub pending_fails: bool,
    pub rows: Mutex<Option<Vec<HandoffRow>>>,
    pub handoff_calls: AtomicUsize,
}

impl Store {
    pub fn answer(&self, rows: Vec<HandoffRow>) {
        *self.rows.lock().unwrap_or_else(PoisonError::into_inner) = Some(rows);
    }
}

impl QueueStore for Arc<Store> {
    fn handoff(
        &self,
        _ids: &[i64],
        _deadline: Instant,
    ) -> impl Future<Output = Result<Vec<HandoffRow>, CollectError>> + Send {
        self.handoff_calls.fetch_add(1, Ordering::Relaxed);
        let rows = self
            .rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| CollectError::unclassified("handoff query failed"));
        std::future::ready(rows)
    }

    fn pending(
        &self,
        _cap: usize,
        _deadline: Instant,
    ) -> impl Future<Output = Result<BoundedCount, CollectError>> + Send {
        let count = if self.pending_fails {
            Err(CollectError::unclassified("pending query failed"))
        } else {
            Ok(BoundedCount {
                value: 3,
                capped: false,
            })
        };
        std::future::ready(count)
    }
}

pub type StubProbe = Probe<View, Stub, Arc<Store>>;

pub fn probe(state: SchedulerState, helper: Stub, store: &Arc<Store>) -> StubProbe {
    Probe {
        instance_id: "collector-c".to_owned(),
        helper_timeout: Duration::from_secs(1),
        db_timeout: Duration::from_secs(1),
        scheduler: Arc::new(View(state)),
        helper: Arc::new(helper),
        store: Arc::clone(store),
        tracker: Arc::new(Tracker::default()),
    }
}

pub fn soon() -> Instant {
    Instant::now() + Duration::from_secs(5)
}
