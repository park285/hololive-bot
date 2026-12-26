use std::fmt;
use std::future::{Future, poll_fn};
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Weak};
use std::task::Poll;
use std::time::{Duration, Instant};

use deadpool::Runtime;
use deadpool::managed::{self, Metrics, QueueMode, RecycleError, RecycleResult, Timeouts};
use deadpool_postgres::ClientWrapper;
use tokio::sync::Semaphore;
use tokio_util::task::TaskTracker;

use super::Error;
use super::config::Config;
use super::lease::{Control, Lease};
use super::metrics::{Counters, PoolMetric};
use super::options::{CancelPolicy, Options};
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
        if conn.client.is_closed() {
            return Err(RecycleError::message("connection closed"));
        }
        if Instant::now() >= conn.expires_at {
            self.counters.lifetime_destroyed();
            return Err(RecycleError::message("connection lifetime elapsed"));
        }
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

#[derive(Clone, Copy)]
enum Lane {
    Ordinary,
    Control,
}

struct Shared {
    pool: managed::Pool<Connector>,
    ordinary: Option<Arc<Semaphore>>,
    acquire_timeout: Option<Duration>,
    counters: Arc<Counters>,
    cancel: Option<CancelPolicy>,
    transport: Transport,
    discards: TaskTracker,
    min_conns: usize,
    max_idle: Duration,
}

#[derive(Clone)]
pub struct Pool {
    shared: Arc<Shared>,
}

impl fmt::Debug for Pool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let status = self.shared.pool.status();
        f.debug_struct("Pool")
            .field("max_conns", &status.max_size)
            .field("size", &status.size)
            .field("idle", &status.available)
            .finish_non_exhaustive()
    }
}

impl Pool {
    pub fn preflight(config: &Config, options: &Options) -> Result<(), Error> {
        prepare(config, options).map(drop)
    }

    pub async fn open(config: &Config, options: &Options) -> Result<Self, Error> {
        let pool = Self {
            shared: Arc::new(prepare(config, options)?),
        };
        if let Err(error) = pool.startup_ping(options.startup_ping_timeout).await {
            pool.close();
            return Err(error);
        }
        let (mode, host, port) = config.describe();
        tracing::info!(
            mode,
            host = %host,
            port,
            database = %config.database,
            min_conns = options.pool.min_conns,
            max_conns = options.pool.max_conns,
            "postgres_pool_connected"
        );
        tokio::spawn(maintain(
            Arc::downgrade(&pool.shared),
            options.pool.health_check_period,
        ));
        Ok(pool)
    }

    pub async fn acquire(&self) -> Result<Lease, Error> {
        self.shared.acquire(Lane::Ordinary).await
    }

    pub async fn acquire_control(&self) -> Result<Lease, Error> {
        self.shared.acquire(Lane::Control).await
    }

    pub async fn acquire_until(&self, deadline: Instant) -> Result<Lease, Error> {
        self.acquire_lane_until(Lane::Ordinary, deadline).await
    }

    pub async fn acquire_control_until(&self, deadline: Instant) -> Result<Lease, Error> {
        self.acquire_lane_until(Lane::Control, deadline).await
    }

    async fn acquire_lane_until(&self, lane: Lane, deadline: Instant) -> Result<Lease, Error> {
        let mut lease = tokio::time::timeout_at(deadline.into(), self.shared.acquire(lane))
            .await
            .unwrap_or(Err(Error::DeadlineExceeded))?;
        lease.set_deadline(deadline);
        Ok(lease)
    }

    pub async fn ping(&self) -> Result<(), Error> {
        self.acquire().await?.ping().await
    }

    pub fn close(&self) {
        self.shared.pool.close();
        if let Some(ordinary) = &self.shared.ordinary {
            ordinary.close();
        }
    }

    pub async fn shutdown(&self, limit: Duration) -> bool {
        self.close();
        self.shared.discards.close();
        tokio::time::timeout(limit, self.shared.discards.wait())
            .await
            .is_ok()
    }

    pub fn visit_metrics(&self, emit: impl FnMut(PoolMetric)) {
        self.shared.counters.visit(self.shared.pool.status(), emit);
    }

    async fn startup_ping(&self, limit: Duration) -> Result<(), Error> {
        let ping = async { self.shared.acquire_unbounded().await?.ping().await };
        tokio::time::timeout(limit, ping)
            .await
            .map_err(|_| Error::StartupPingTimeout)?
    }
}

fn prepare(config: &Config, options: &Options) -> Result<Shared, Error> {
    config.validate()?;
    options.validate()?;
    let transport = Transport::new(&config.tls)?;
    let counters = Arc::new(Counters::default());
    let connector = Connector {
        config: config.client_config(&options.runtime_params, options.startup_ping_timeout),
        transport: transport.clone(),
        counters: Arc::clone(&counters),
        lifetime: options.pool.max_lifetime,
        jitter: options.pool.lifetime_jitter,
        after_connect: options.after_connect.clone(),
    };
    let timeouts = Timeouts {
        wait: None,
        create: Some(options.startup_ping_timeout),
        recycle: Some(options.pool.acquire_ping_timeout),
    };
    let pool = managed::Pool::builder(connector)
        .max_size(options.pool.max_conns)
        .timeouts(timeouts)
        .queue_mode(QueueMode::Lifo)
        .runtime(Runtime::Tokio1)
        .build()
        .map_err(|_| Error::PoolClosed)?;
    let ordinary = options
        .acquire
        .filter(|policy| policy.reserved_conns > 0)
        .map(|policy| {
            Arc::new(Semaphore::new(
                options.pool.max_conns - policy.reserved_conns,
            ))
        });
    Ok(Shared {
        pool,
        ordinary,
        acquire_timeout: options.acquire.map(|policy| policy.timeout),
        counters,
        cancel: options.cancel,
        transport,
        discards: TaskTracker::new(),
        min_conns: options.pool.min_conns,
        max_idle: options.pool.max_idle,
    })
}

impl Shared {
    async fn acquire(&self, lane: Lane) -> Result<Lease, Error> {
        let attempt = self.counters.attempt(self.exhausted(lane));
        let leased = match self.acquire_timeout {
            Some(limit) => tokio::time::timeout(limit, self.checkout(lane))
                .await
                .unwrap_or(Err(Error::AcquireTimeout)),
            None => self.checkout(lane).await,
        };
        attempt.settle(leased.as_ref().err());
        leased
    }

    async fn acquire_unbounded(&self) -> Result<Lease, Error> {
        let attempt = self.counters.attempt(self.exhausted(Lane::Ordinary));
        let leased = self.checkout(Lane::Ordinary).await;
        attempt.settle(leased.as_ref().err());
        leased
    }

    fn exhausted(&self, lane: Lane) -> bool {
        let idle = self.pool.status().available > 0;
        match (lane, &self.ordinary) {
            (Lane::Ordinary, Some(permits)) => !idle || permits.available_permits() == 0,
            _ => !idle,
        }
    }

    async fn checkout(&self, lane: Lane) -> Result<Lease, Error> {
        let permit = match (lane, &self.ordinary) {
            (Lane::Ordinary, Some(permits)) => Some(
                Arc::clone(permits)
                    .acquire_owned()
                    .await
                    .map_err(|_| Error::PoolClosed)?,
            ),
            _ => None,
        };
        let object = self.pool.get().await.map_err(Error::from_pool)?;
        let control = Control::new(
            self.cancel,
            self.transport.clone(),
            object.client.cancel_token(),
            self.discards.clone(),
        );
        Ok(Lease::new(object, permit, control))
    }

    fn evict(&self) {
        let now = Instant::now();
        let mut spare = self.pool.status().size.saturating_sub(self.min_conns);
        self.pool.retain(|conn, _| {
            let keep = self.keeps(conn, now, spare > 0);
            if !keep {
                spare = spare.saturating_sub(1);
            }
            keep
        });
    }

    fn keeps(&self, conn: &PgConn, now: Instant, spare: bool) -> bool {
        if conn.client.is_closed() {
            return false;
        }
        if now >= conn.expires_at {
            self.counters.lifetime_destroyed();
            return false;
        }
        if spare && now.saturating_duration_since(conn.released_at) > self.max_idle {
            self.counters.idle_destroyed();
            return false;
        }
        true
    }

    async fn top_up(&self) {
        let status = self.pool.status();
        let missing = self.min_conns.saturating_sub(status.size);
        if missing == 0 {
            return;
        }
        let immediate = Timeouts {
            wait: Some(Duration::ZERO),
            ..self.pool.timeouts()
        };
        let mut checkouts: Vec<_> = (0..status.available + missing)
            .map(|_| Box::pin(self.pool.timeout_get(&immediate)))
            .collect();
        poll_fn(|cx| {
            let mut settled = Vec::new();
            checkouts.retain_mut(|checkout| match checkout.as_mut().poll(cx) {
                Poll::Ready(object) => {
                    settled.extend(object.ok());
                    false
                }
                Poll::Pending => true,
            });
            let now = Instant::now();
            for mut object in settled {
                object.released_at = now;
            }
            if checkouts.is_empty() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}

async fn maintain(shared: Weak<Shared>, period: Duration) {
    loop {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        if shared.pool.is_closed() {
            return;
        }
        shared.evict();
        shared.top_up().await;
        drop(shared);
        tokio::time::sleep(period).await;
    }
}
