use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deadpool::managed::{self, Metrics, RecycleError, RecycleResult};
use deadpool_postgres::ClientWrapper;

use super::config::Config;
use super::metrics::Counters;
use super::options::Options;
use super::statement::Statement;
use super::transport::Transport;

const PING_AFTER_IDLE: Duration = Duration::from_secs(1);

pub(super) struct Connector {
    config: tokio_postgres::Config,
    transport: Transport,
    counters: Arc<Counters>,
    lifetime: Duration,
    jitter: Duration,
    after_connect: Option<Statement>,
}

pub(super) struct PgConn {
    pub(super) client: ClientWrapper,
    expires_at: Instant,
    pub(super) released_at: Instant,
}

impl Connector {
    pub(super) fn new(
        config: &Config,
        options: &Options,
        transport: Transport,
        counters: Arc<Counters>,
    ) -> Self {
        Self {
            config: config.client_config(&options.runtime_params, options.startup_ping_timeout),
            transport,
            counters,
            lifetime: options.pool.max_lifetime,
            jitter: options.pool.lifetime_jitter,
            after_connect: options.after_connect.clone(),
        }
    }
}

impl PgConn {
    pub(super) fn check_lifetime(
        &self,
        now: Instant,
        counters: &Counters,
    ) -> Result<(), &'static str> {
        if self.client.is_closed() {
            return Err("connection closed");
        }
        if now >= self.expires_at {
            counters.lifetime_destroyed();
            return Err("connection lifetime elapsed");
        }
        Ok(())
    }
}

impl managed::Manager for Connector {
    type Type = PgConn;
    type Error = tokio_postgres::Error;

    async fn create(&self) -> Result<PgConn, tokio_postgres::Error> {
        let _connecting = self.counters.connecting();
        let (client, task) = Box::pin(self.transport.connect(&self.config)).await?;
        if let Some(statement) = &self.after_connect {
            client.batch_execute(statement.sql()).await?;
        }
        let now = Instant::now();
        Ok(PgConn {
            client: ClientWrapper::new(client, task),
            expires_at: now + self.lifetime + jitter(self.jitter),
            released_at: now,
        })
    }

    async fn recycle(
        &self,
        conn: &mut PgConn,
        _: &Metrics,
    ) -> RecycleResult<tokio_postgres::Error> {
        conn.check_lifetime(Instant::now(), &self.counters)
            .map_err(RecycleError::message)?;
        if conn.released_at.elapsed() > PING_AFTER_IDLE {
            conn.client.simple_query("").await?;
        }
        Ok(())
    }
}

fn jitter(span: Duration) -> Duration {
    let span = u64::try_from(span.as_nanos()).unwrap_or(u64::MAX);
    if span == 0 {
        return Duration::ZERO;
    }
    Duration::from_nanos(RandomState::new().hash_one(Instant::now()) % span)
}
