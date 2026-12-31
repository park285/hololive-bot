use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process_group};
use tokio::time::{Instant, sleep, timeout};

use super::{AsyncWriteExt, STDERR_DRAIN_GRACE, STDERR_TAIL_LIMIT, StderrTail, Worker, WorkerExit};
use crate::pobroker::context::Ctx;
use crate::testkit::fake_node;

struct KillOnDrop(Option<Pid>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            kill_process_group(pid, Signal::KILL).ok();
        }
    }
}

async fn wait_for_pid(path: &std::path::Path) -> Pid {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let parsed = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .and_then(Pid::from_raw);
        if let Some(pid) = parsed {
            return pid;
        }
        assert!(Instant::now() < deadline, "grandchild never recorded pid");
        sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for_abort(handle: &tokio::task::AbortHandle) {
    timeout(Duration::from_secs(1), async {
        while !handle.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("stderr_drain task aborted");
}

#[test]
fn stderr_tail_exact_limit_on_empty_buffer_is_not_truncated() {
    let exact = vec![b'a'; STDERR_TAIL_LIMIT];
    let mut tail = StderrTail::default();
    tail.push(&exact);
    assert_eq!(tail.snapshot().0.len(), STDERR_TAIL_LIMIT);
    assert!(!tail.snapshot().1);

    tail.push(&[]);
    assert!(!tail.snapshot().1);

    tail.push(b"z");
    let (snapshot, truncated) = tail.snapshot();
    assert_eq!((truncated, snapshot.len()), (true, STDERR_TAIL_LIMIT));
    assert!(snapshot.ends_with('z'));
}

#[test]
fn stderr_tail_marks_truncated_when_bytes_are_dropped() {
    let exact = vec![b'a'; STDERR_TAIL_LIMIT];
    let mut non_empty = StderrTail::default();
    non_empty.push(b"x");
    non_empty.push(&exact);
    let (snapshot, truncated) = non_empty.snapshot();
    assert!(truncated);
    assert_eq!(snapshot.as_bytes(), exact.as_slice());

    let mut over = StderrTail::default();
    let mut oversized = vec![b'b'; STDERR_TAIL_LIMIT + 1];
    oversized[STDERR_TAIL_LIMIT] = b'!';
    over.push(&oversized);
    let (snapshot, truncated) = over.snapshot();
    assert_eq!((truncated, snapshot.len()), (true, STDERR_TAIL_LIMIT));
    assert!(snapshot.ends_with('!'));
}

#[tokio::test]
async fn diagnostics_waits_for_reap_even_when_stderr_closes_first() {
    let worker = Worker::start(
        &Ctx::with_timeout(Duration::from_secs(5)),
        &fake_node("close-stderr-first"),
        "unused",
    )
    .expect("worker starts");

    timeout(Duration::from_secs(5), worker.stderr_done.cancelled())
        .await
        .expect("stderr closes early");

    let diag_worker = std::sync::Arc::clone(&worker);
    let diag_task = tokio::spawn(async move { diag_worker.diagnostics().await });
    sleep(Duration::from_millis(5)).await;
    worker.release().await;

    let diagnostics = timeout(Duration::from_secs(5), diag_task)
        .await
        .expect("diagnostics returned")
        .expect("diagnostics task joined");
    assert_eq!(diagnostics.exit, Some(WorkerExit::Exited(7)));
}

#[tokio::test]
async fn diagnostics_aborts_stderr_drain_when_grandchild_holds_pipe() {
    let dir = tempfile::tempdir().expect("tempdir");
    let holder_pid_file = dir.path().join("holder.pid");
    let worker = Worker::start(
        &Ctx::with_timeout(Duration::from_secs(5)),
        &fake_node("grandchild-stderr"),
        &holder_pid_file.to_string_lossy(),
    )
    .expect("worker starts");
    let _cleanup = KillOnDrop(Some(wait_for_pid(&holder_pid_file).await));

    worker.stop().await.expect("worker stops");
    let started = Instant::now();
    let diagnostics = timeout(Duration::from_secs(2), worker.diagnostics())
        .await
        .expect("diagnostics bounded by STDERR_DRAIN_GRACE");
    assert!(started.elapsed() >= STDERR_DRAIN_GRACE);
    assert!(diagnostics.stderr_tail.contains("from-worker"));
    wait_for_abort(&worker.stderr_drain).await;
    assert!(worker.stderr_drain_finished());
}

#[tokio::test]
async fn drop_aborts_stderr_drain_when_grandchild_holds_pipe() {
    let dir = tempfile::tempdir().expect("tempdir");
    let holder_pid_file = dir.path().join("holder.pid");
    let worker = Worker::start(
        &Ctx::with_timeout(Duration::from_secs(5)),
        &fake_node("grandchild-stderr"),
        &holder_pid_file.to_string_lossy(),
    )
    .expect("worker starts");
    let _cleanup = KillOnDrop(Some(wait_for_pid(&holder_pid_file).await));
    let drain_handle = worker.stderr_drain.clone();
    drop(worker);
    wait_for_abort(&drain_handle).await;
}

impl Worker {
    pub(in super::super) const fn group_pid(&self) -> Pid {
        self.group
    }

    pub(in super::super) fn stderr_drain_finished(&self) -> bool {
        self.stderr_drain.is_finished()
    }

    pub(in super::super) async fn release(&self) {
        let mut stdin = self.stdin.lock().await;
        let pipe = stdin.as_mut().expect("worker stdin is open");
        pipe.write_all(b"exit\n")
            .await
            .expect("worker accepts input");
    }
}
