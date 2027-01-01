use super::*;
use crate::bot::runtime::durable::state::MAX_WAKE_TIMERS;

#[tokio::test(start_paused = true)]
async fn delayed_wakes_are_bounded_per_runtime_and_stop_on_shutdown() {
    let wakeups = DurableWakeups::new(Arc::new(Notify::new()));
    let stop = CancellationToken::new();
    let delay = Duration::from_secs(2);
    let start = Instant::now();
    wakeups.schedule_outbox(delay, &stop);
    wakeups.outbox.notified().await;
    assert_eq!(start.elapsed(), delay);
    let reserved = Arc::clone(&wakeups.wake_timers)
        .try_acquire_many_owned(u32::try_from(MAX_WAKE_TIMERS - 1).expect("timer cap"))
        .expect("reserve timer slots");
    wakeups.schedule_handoff(delay, &stop);
    assert_eq!(wakeups.wake_timers.available_permits(), 0);
    wakeups.schedule_outbox(delay, &CancellationToken::new());
    stop.cancel();
    drop(reserved);
    let unexpected = tokio::time::timeout(delay * 2, async {
        tokio::select! {
            () = wakeups.outbox.notified() => (),
            () = wakeups.handoff.notified() => (),
        }
    })
    .await;
    assert!(unexpected.is_err());
    assert_eq!(wakeups.wake_timers.available_permits(), MAX_WAKE_TIMERS);
}
