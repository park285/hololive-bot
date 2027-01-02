use std::sync::Arc;
use std::time::Duration;

use kakaotalk_bot::BotToken;
use kakaotalk_bot_runtime::{BotRuntime, RuntimeError, ShutdownReport};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::ingress::InboxSink;

const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

pub struct Gateway {
    token: BotToken,
    sink: Arc<InboxSink>,
}

impl Gateway {
    pub const fn new(token: BotToken, sink: Arc<InboxSink>) -> Self {
        Self { token, sink }
    }

    pub async fn run(self, stop: CancellationToken) {
        let mut backoff = INITIAL_BACKOFF;
        while !stop.is_cancelled() {
            let started = Instant::now();
            log_stopped(&self.run_once(&stop).await);
            let delay = next_delay(backoff, started.elapsed());
            if stop
                .run_until_cancelled(tokio::time::sleep(delay))
                .await
                .is_none()
            {
                return;
            }
            backoff = delay.saturating_mul(2).min(MAX_BACKOFF);
        }
    }

    async fn run_once(&self, stop: &CancellationToken) -> Result<ShutdownReport, RuntimeError> {
        BotRuntime::builder(self.token.clone(), Arc::clone(&self.sink))
            .build()?
            .run_until(stop.cancelled())
            .await
    }
}

fn next_delay(backoff: Duration, connected_for: Duration) -> Duration {
    if connected_for >= MAX_BACKOFF {
        INITIAL_BACKOFF
    } else {
        backoff
    }
}

fn log_stopped(result: &Result<ShutdownReport, RuntimeError>) {
    match result {
        Ok(report) => tracing::info!(
            admitted = report.admitted,
            already_accepted = report.already_accepted,
            rejected = report.rejected,
            failed = report.failed,
            overloaded = report.overloaded,
            drained_cleanly = report.drained_cleanly,
            "kakao official gateway stopped"
        ),
        Err(error) => tracing::error!(error = %error, "kakao official gateway failed"),
    }
}
