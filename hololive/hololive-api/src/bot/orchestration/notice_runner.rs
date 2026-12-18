use std::time::Duration;

use hololive_bot_commands::handlers::{
    LiveRoomLister, MemberLookup, NoticeStager, ScheduleCardRenderer, ScheduleNoticeRepo,
    SchedulePosterNotifier,
};
use tokio::time::{Instant, MissedTickBehavior, interval_at};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_NOTICE_INTERVAL: Duration = Duration::from_secs(30);
const MIN_NOTICE_INTERVAL: Duration = Duration::from_millis(1);

pub struct NoticeRunner<N, M, C, R, S> {
    notifier: SchedulePosterNotifier<N, M, C, R, S>,
    interval: Duration,
}

impl<N, M, C, R, S> NoticeRunner<N, M, C, R, S>
where
    N: ScheduleNoticeRepo,
    M: MemberLookup,
    C: ScheduleCardRenderer,
    R: LiveRoomLister,
    S: NoticeStager,
{
    pub const fn new(notifier: SchedulePosterNotifier<N, M, C, R, S>) -> Self {
        Self::with_interval(notifier, DEFAULT_NOTICE_INTERVAL)
    }

    pub const fn with_interval(
        notifier: SchedulePosterNotifier<N, M, C, R, S>,
        interval: Duration,
    ) -> Self {
        Self { notifier, interval }
    }

    pub async fn run(&self, shutdown: &CancellationToken) {
        let period = self.interval.max(MIN_NOTICE_INTERVAL);
        let mut ticker = interval_at(Instant::now() + period, period);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            if shutdown.is_cancelled() {
                return;
            }
            self.drain(shutdown).await;
            if shutdown.run_until_cancelled(ticker.tick()).await.is_none() {
                return;
            }
        }
    }

    async fn drain(&self, shutdown: &CancellationToken) {
        loop {
            let Some(next) = shutdown
                .run_until_cancelled(self.notifier.notify_next())
                .await
            else {
                return;
            };
            match next {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    tracing::warn!(error = %error, "Schedule poster notice failed");
                    return;
                }
            }
        }
    }
}
