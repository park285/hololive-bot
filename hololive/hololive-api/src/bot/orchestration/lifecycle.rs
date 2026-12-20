use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use hololive_valkey::{Error as ValkeyError, Valkey};
use iris_client::{Client, Error as IrisError};
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;

pub const VALKEY_READY_TIMEOUT: Duration = Duration::from_secs(5);
pub const IRIS_WAIT_TIMEOUT: Duration = Duration::from_mins(10);
pub const IRIS_PING_INTERVAL: Duration = Duration::from_secs(2);
pub const IRIS_PING_TIMEOUT: Duration = Duration::from_secs(3);

pub trait ReadyCache: Send + Sync {
    fn ping(&self) -> impl Future<Output = Result<(), ValkeyError>> + Send;
}

impl ReadyCache for Arc<Valkey> {
    fn ping(&self) -> impl Future<Output = Result<(), ValkeyError>> + Send {
        Valkey::ping(self)
    }
}

pub trait IrisReady: Send + Sync {
    fn ping(&self) -> impl Future<Output = Result<(), IrisError>> + Send;
}

impl IrisReady for Arc<Client> {
    fn ping(&self) -> impl Future<Output = Result<(), IrisError>> + Send {
        Client::ping(self)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LifecycleError {
    #[error("valkey not ready: {0}")]
    ValkeyNotReady(String),
    #[error("bot lifecycle cancelled")]
    Cancelled,
}

#[derive(Clone, Copy, Debug)]
pub struct LifecycleConfig {
    pub valkey_timeout: Duration,
    pub iris_wait_timeout: Duration,
    pub iris_ping_interval: Duration,
    pub iris_ping_timeout: Duration,
}

impl Default for LifecycleConfig {
    fn default() -> Self {
        Self {
            valkey_timeout: VALKEY_READY_TIMEOUT,
            iris_wait_timeout: IRIS_WAIT_TIMEOUT,
            iris_ping_interval: IRIS_PING_INTERVAL,
            iris_ping_timeout: IRIS_PING_TIMEOUT,
        }
    }
}

pub struct BotLifecycle<C, I> {
    cache: C,
    iris: I,
    iris_base_url: String,
    config: LifecycleConfig,
}

impl<C, I> BotLifecycle<C, I>
where
    C: ReadyCache,
    I: IrisReady,
{
    pub fn new(cache: C, iris: I, iris_base_url: impl Into<String>) -> Self {
        Self::with_config(cache, iris, iris_base_url, LifecycleConfig::default())
    }

    pub fn with_config(
        cache: C,
        iris: I,
        iris_base_url: impl Into<String>,
        config: LifecycleConfig,
    ) -> Self {
        Self {
            cache,
            iris,
            iris_base_url: iris_base_url.into(),
            config,
        }
    }

    pub async fn start(&self, shutdown: &CancellationToken) -> Result<(), LifecycleError> {
        self.verify_valkey(shutdown).await?;
        self.wait_for_iris(shutdown).await;
        if !shutdown.is_cancelled() {
            tracing::info!("Bot started");
        }
        shutdown.cancelled().await;
        tracing::info!("Shutting down Bot");
        Ok(())
    }

    async fn verify_valkey(&self, shutdown: &CancellationToken) -> Result<(), LifecycleError> {
        let ping = timeout(self.config.valkey_timeout, self.cache.ping());
        match shutdown.run_until_cancelled(ping).await {
            Some(Ok(Ok(()))) => Ok(()),
            Some(Ok(Err(error))) => {
                tracing::error!(error = %error, "Valkey connection failed");
                Err(LifecycleError::ValkeyNotReady(error.to_string()))
            }
            Some(Err(_)) => {
                tracing::error!("Valkey connection timed out");
                Err(LifecycleError::ValkeyNotReady("timed out".to_owned()))
            }
            None => Err(LifecycleError::Cancelled),
        }
    }

    async fn wait_for_iris(&self, shutdown: &CancellationToken) {
        let started = Instant::now();
        let deadline = started + self.config.iris_wait_timeout;
        let mut number = 0_u32;
        while !shutdown.is_cancelled() {
            number += 1;
            let attempt = IrisAttempt {
                started,
                deadline,
                number,
            };
            if self.try_ping_iris(shutdown, attempt).await {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || shutdown.is_cancelled() {
                break;
            }
            let sleep_for = self.config.iris_ping_interval.min(remaining);
            if shutdown
                .run_until_cancelled(tokio::time::sleep(sleep_for))
                .await
                .is_none()
            {
                return;
            }
        }
        if !shutdown.is_cancelled() {
            tracing::warn!(
                iris_url = %self.iris_base_url,
                waited_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                "Iris server not ready yet, continuing bot startup"
            );
        }
    }

    async fn try_ping_iris(&self, shutdown: &CancellationToken, attempt: IrisAttempt) -> bool {
        let remaining = attempt.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        let ping_budget = self.config.iris_ping_timeout.min(remaining);
        let ping = timeout(ping_budget, self.iris.ping());
        let ok = matches!(shutdown.run_until_cancelled(ping).await, Some(Ok(Ok(()))));
        if ok {
            tracing::info!(
                attempt = attempt.number,
                waited_ms =
                    u64::try_from(attempt.started.elapsed().as_millis()).unwrap_or(u64::MAX),
                "Iris server is ready"
            );
            return true;
        }
        if attempt.number == 1 && !shutdown.is_cancelled() {
            tracing::warn!(
                iris_url = %self.iris_base_url,
                timeout_ms = u64::try_from(self.config.iris_wait_timeout.as_millis()).unwrap_or(u64::MAX),
                "Iris server not ready yet, polling until ready"
            );
        }
        false
    }
}

#[derive(Clone, Copy)]
struct IrisAttempt {
    started: Instant,
    deadline: Instant,
    number: u32,
}
