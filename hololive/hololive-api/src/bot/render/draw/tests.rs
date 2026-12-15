use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Waker};
use std::time::Duration;

use hololive_shared::panicguard::Offloaded;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::{Drawing, Priority, RenderExecutor};

const WAIT: Duration = Duration::from_secs(5);

struct Blocked {
    release: mpsc::Sender<()>,
    thread: JoinHandle<Result<(), Offloaded>>,
}

async fn block(executor: RenderExecutor) -> Blocked {
    let (entered, started) = oneshot::channel();
    let (release, hold) = mpsc::channel();
    let thread = tokio::spawn(async move {
        let draw = Drawing::new(Arc::new(()), executor);
        let demand = draw.demand(&0, Priority::Request);
        draw.run("test-block", &demand, move |()| {
            entered.send(()).expect("notify test");
            hold.recv_timeout(WAIT).expect("release draw");
        })
        .await
    });
    timeout(WAIT, started)
        .await
        .expect("started")
        .expect("entered");
    Blocked { release, thread }
}

pub(super) fn pending<T: Future>(work: Pin<&mut T>) {
    let mut cx = Context::from_waker(Waker::noop());
    assert!(work.poll(&mut cx).is_pending());
}

#[tokio::test]
async fn orders_by_priority_then_arrival_and_promotes_a_shared_prewarm() {
    use Priority::{Notice, Prewarm, Request};
    let executor = RenderExecutor::new(1);
    let held = block(executor.clone()).await;
    let log = Arc::new(Mutex::new(Vec::new()));
    let draw = Drawing::new(Arc::clone(&log), executor);
    let demands = [Prewarm, Notice, Prewarm, Request, Request, Notice]
        .into_iter()
        .enumerate()
        .map(|(i, priority)| draw.demand(&i, priority))
        .collect::<Vec<_>>();
    let mut tasks = Vec::new();
    for (i, demand) in demands.iter().enumerate() {
        let mut task = Box::pin(draw.run("order", demand, move |items| {
            items.lock().expect("items").push(i);
        }));
        pending(task.as_mut());
        tasks.push(task);
    }
    let _request = draw.demand(&2, Request);
    let _prewarm = draw.demand(&2, Prewarm);
    assert_eq!(demands[2].current(), Request);
    held.release.send(()).expect("release");
    for task in tasks {
        timeout(WAIT, task)
            .await
            .expect("scheduled")
            .expect("completed");
    }
    assert_eq!(*log.lock().expect("items"), [2, 3, 4, 1, 5, 0]);
}

#[tokio::test]
async fn abandoning_running_work_does_not_free_its_thread_and_queued_work_is_cancelled() {
    let executor = RenderExecutor::new(8);
    let held = block(executor.clone()).await;
    let other = block(executor.clone()).await;
    held.thread.abort();
    assert!(held.thread.await.expect_err("aborted").is_cancelled());
    let draw = Drawing::new(Arc::new(()), executor);
    let demand = draw.demand(&1, Priority::Request);
    let (tx, mut rx) = oneshot::channel();
    let mut skipped = Box::pin(draw.run("skipped", &demand, move |()| tx.send(())));
    pending(skipped.as_mut());
    drop(skipped);
    assert_eq!(rx.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    let mut next = Box::pin(draw.run("next", &demand, |()| 42));
    pending(next.as_mut());
    held.release.send(()).expect("release");
    assert_eq!(timeout(WAIT, next).await.expect("scheduled"), Ok(42));
    other.release.send(()).expect("release");
    other.thread.await.expect("task").expect("draw");
}

#[tokio::test]
async fn a_panicking_job_does_not_kill_the_render_thread() {
    let draw = Drawing::new(Arc::new(()), RenderExecutor::new(1));
    let demand = draw.demand(&0, Priority::Notice);
    let result = draw.run("panicking", &demand, |()| panic!("draw")).await;
    assert!(matches!(result, Err(Offloaded::Panicked(_))));
    let next = draw.run("next", &demand, |()| 42);
    assert_eq!(timeout(WAIT, next).await.expect("scheduled"), Ok(42));
}

#[test]
fn draws_while_the_tokio_blocking_pool_is_saturated() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_time()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let (release, held) = mpsc::channel();
        let (entered, ready) = oneshot::channel();
        let sleeper = tokio::task::spawn_blocking(move || {
            entered.send(()).expect("notify");
            held.recv_timeout(WAIT).expect("release");
        });
        ready.await.expect("entered");
        let draw = Drawing::new(Arc::new(()), RenderExecutor::new(1));
        let demand = draw.demand(&0, Priority::Request);
        let result = draw.run("isolated", &demand, |()| {
            std::thread::current().name().map(str::to_owned)
        });
        let thread = timeout(WAIT, result)
            .await
            .expect("scheduled")
            .expect("draw");
        release.send(()).expect("release");
        sleeper.await.expect("sleeper");
        assert_eq!(thread.as_deref(), Some("holo-render-0"));
    });
}
