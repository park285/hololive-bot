use super::*;
use tokio::time::Instant;

#[tokio::test(start_paused = true)]
async fn only_a_timer_expiry_counts_as_an_idle_poll() {
    let stop = CancellationToken::new();
    let wake = Notify::new();
    let poll = Semaphore::new(1);
    let delay = Duration::from_secs(2);
    let start = Instant::now();
    wake.notify_one();
    assert_eq!(
        wait_durable_idle(&stop, delay, &wake, &poll).await,
        Wake::Notified
    );
    assert_eq!(Instant::now(), start);
    assert_eq!(
        wait_durable_idle(&stop, delay, &wake, &poll).await,
        Wake::Poll
    );
    assert_eq!(start.elapsed(), delay);
    let _permit = poll.try_acquire().expect("reserve poll");
    let later = async {
        tokio::time::sleep(delay * 2).await;
        wake.notify_one();
    };
    let (cause, ()) = tokio::join!(wait_durable_idle(&stop, delay, &wake, &poll), later);
    assert_eq!(cause, Wake::Notified);
    stop.cancel();
    wake.notify_one();
    assert_eq!(
        wait_durable_idle(&stop, delay, &wake, &poll).await,
        Wake::Shutdown
    );
}
