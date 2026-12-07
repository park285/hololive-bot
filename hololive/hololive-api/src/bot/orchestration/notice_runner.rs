use std::time::Duration;

use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;

use crate::bot::handlers::{
    LiveRoomLister, MemberLookup, ReplySink, ScheduleCardRenderer, ScheduleNoticeRepo,
    SchedulePosterNotifier,
};

pub const DEFAULT_NOTICE_INTERVAL: Duration = Duration::from_secs(30);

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
    S: ReplySink,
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
        let mut ticker = interval(self.interval);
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
        while !shutdown.is_cancelled() {
            match shutdown
                .run_until_cancelled(self.notifier.notify_next())
                .await
            {
                None | Some(Ok(false)) => return,
                Some(Ok(true)) => {}
                Some(Err(error)) => {
                    tracing::warn!(error = %error, "Schedule poster notice failed");
                    return;
                }
            }
        }
    }
}
