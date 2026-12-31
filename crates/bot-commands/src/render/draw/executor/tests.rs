use std::sync::Arc;
use std::time::Duration;

use tokio::time::timeout;

use super::super::{Demand, Priority};
use super::{Entry, PER_PRIORITY, PROMOTION_INTERVAL, RenderExecutor, State};

const WAIT: Duration = Duration::from_secs(5);

#[test]
fn long_waits_are_promoted_to_prevent_starvation() {
    let mut state = State::default();
    for (turn, priority) in [(0, Priority::Prewarm), (1, Priority::Request)] {
        state.waiting.push_back(Entry {
            id: turn,
            turn,
            work: Box::new(|_| {}),
            demand: Demand::new(priority),
        });
    }
    state.turn = 2 * PROMOTION_INTERVAL;
    let _ = state.take().expect("next");
    assert_eq!(state.waiting.front().expect("remaining").id, 1);
}

#[tokio::test]
async fn promotion_unblocks_admission_even_when_the_prewarm_queue_is_full() {
    let executor = RenderExecutor::new(1);
    let low = Demand::new(Priority::Prewarm);
    let _full = executor.0.admission[Priority::Prewarm as usize]
        .acquire_many(u32::try_from(PER_PRIORITY).expect("permit count"))
        .await
        .expect("fill queue");
    let mut wait = std::pin::pin!(executor.admit(&low));
    super::super::tests::pending(wait.as_mut());
    low.promote(Priority::Request);
    let admitted = timeout(WAIT, wait)
        .await
        .expect("promoted")
        .expect("admitted");
    drop(admitted);
}

#[tokio::test]
async fn dropping_the_last_owner_stops_idle_workers() {
    let executor = RenderExecutor::new(2);
    let queue = Arc::downgrade(&executor.0.queue);
    executor
        .run("startup", &Demand::new(Priority::Request), || ())
        .await
        .expect("run");
    drop(executor);
    timeout(WAIT, async {
        while queue.strong_count() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("workers stopped");
}

impl RenderExecutor {
    pub(in crate::render) fn queued(&self) -> Vec<Priority> {
        self.0
            .queue
            .lock()
            .waiting
            .iter()
            .map(|item| item.demand.current())
            .collect()
    }
}
