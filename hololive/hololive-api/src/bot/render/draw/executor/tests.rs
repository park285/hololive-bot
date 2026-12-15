use std::sync::{Arc, mpsc};
use std::thread::{self, ThreadId};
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
            work: Box::new(|_, _| {}),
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
    low.0.send_replace(Priority::Request);
    let admitted = timeout(WAIT, wait)
        .await
        .expect("promoted")
        .expect("admitted");
    drop(admitted);
}

fn run_helper(queue: &super::Queue) -> (ThreadId, Result<ThreadId, mpsc::RecvTimeoutError>) {
    let (tx, rx) = mpsc::channel();
    queue.help(Box::new(move |_, _| {
        tx.send(thread::current().id()).expect("notify");
    }));
    (thread::current().id(), rx.recv_timeout(WAIT))
}

#[tokio::test]
async fn page_helpers_use_an_idle_worker_or_are_dropped_immediately() {
    for capacity in [1, 2] {
        let executor = RenderExecutor::new(capacity);
        let queue = Arc::clone(&executor.0.queue);
        let work = move || run_helper(&queue);
        let priority = Demand::new(Priority::Request);
        let (caller, helper) = timeout(WAIT, executor.run("pages", &priority, work))
            .await
            .expect("scheduled")
            .expect("render");
        if capacity == 1 {
            assert_eq!(helper, Err(mpsc::RecvTimeoutError::Disconnected));
        } else {
            assert_ne!(caller, helper.expect("spare thread"));
        }
    }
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

#[test]
fn a_page_helper_yields_only_to_more_urgent_work_and_observes_promotions() {
    let mut state = State::default();
    let owner = Demand::new(Priority::Notice);
    let waiting = Demand::new(Priority::Prewarm);
    state.waiting.push_back(Entry {
        id: 0,
        turn: 0,
        demand: waiting.clone(),
        work: Box::new(|_, _| {}),
    });
    assert!(state.can_continue(&owner));
    waiting.0.send_replace(Priority::Request);
    assert!(!state.can_continue(&owner));
    owner.0.send_replace(Priority::Request);
    assert!(state.can_continue(&owner));
}
