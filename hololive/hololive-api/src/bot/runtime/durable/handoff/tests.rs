use super::*;

#[tokio::test]
async fn ready_completions_do_not_starve_under_repeated_wakeups() {
    let shutdown = CancellationToken::new();
    let wake = Notify::new();
    let mut pending = PendingChecks::default();
    let (done, finished) = tokio::sync::oneshot::channel();
    pending.spawn(OffsetDateTime::UNIX_EPOCH, async move {
        done.send(()).expect("completion");
    });
    finished.await.expect("finished task");
    wake.notify_one();
    assert!(!pending.refill_ready(&wake, &shutdown).await);
    assert!(pending.tasks.is_empty());
    assert!(pending.deadlines.is_empty());
}

#[tokio::test(start_paused = true)]
async fn refill_timer_reopens_a_single_slot_even_without_a_notification() {
    let shutdown = CancellationToken::new();
    let wake = Notify::new();
    let mut pending = PendingChecks::default();
    let check = OffsetDateTime::UNIX_EPOCH;
    for _ in 1..BATCH_SIZE {
        pending.spawn(check, std::future::pending());
    }
    pending.spawn(check, async {});
    let start = tokio::time::Instant::now();
    assert!(pending.refill_ready(&wake, &shutdown).await);
    assert_eq!(start.elapsed(), FIRST_CHECK);
    assert_eq!(pending.tasks.len(), BATCH_SIZE - 1);
    assert_eq!(pending.earliest(), Some(check));
}

#[tokio::test(start_paused = true)]
async fn refill_timer_reopens_partial_batch_without_notification() {
    let shutdown = CancellationToken::new();
    let wake = Notify::new();
    let mut pending = PendingChecks::default();
    let check = OffsetDateTime::UNIX_EPOCH;
    pending.spawn(check, std::future::pending());
    let start = tokio::time::Instant::now();
    assert!(pending.refill_ready(&wake, &shutdown).await);
    assert_eq!(start.elapsed(), FIRST_CHECK);
    assert_eq!(pending.tasks.len(), 1);
    assert_eq!(pending.earliest(), Some(check));
}
