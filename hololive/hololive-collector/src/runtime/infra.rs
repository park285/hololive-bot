use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use envutil::Env;
use hololive_collector_core::providerhttp::{ProviderHttpClient, TransportConfig};
use hololive_collector_providers::eventgrade;
use hololive_collector_providers::holodexcollector::HolodexClient;
use hololive_collector_providers::officialcollector::OfficialClient;
use hololive_collector_providers::xtimeline;
use hololive_collector_youtubejs::{
    DEFAULT_REQUEST_BODY_LIMIT, Helper, RateLimiter, Rpc, RpcMetrics,
};
use hololive_db::database::{self, DatabaseError, RuntimePool};
use hololive_db::postgres::Pool;
use hololive_model::contracts::sourceobservation::Provider;
use hololive_shared::failure::{Context, Failure, render};
use tokio::time::{Instant, sleep_until, timeout_at};

use crate::config::{Config, RuntimeConfig};

pub const DATABASE_POOL: RuntimePool<'static> = RuntimePool {
    name: "collector",
    reserved_conns: 1,
};
const DATABASE_WAIT_LIMIT: Duration = Duration::from_secs(90);
pub const DATABASE_RETRY: Duration = Duration::from_secs(5);
const PROVIDER_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PROVIDER_HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const PROVIDER_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const PROVIDER_MAX_IDLE: usize = 8;

pub struct Infrastructure {
    pub pool: Pool,
    pub helper: Arc<Helper>,
    pub rpc: Arc<Rpc>,
    pub rpc_metrics: Arc<RpcMetrics>,
    pub holodex: Arc<HolodexClient>,
    pub official: Arc<OfficialClient>,
    pub event_grade: Option<Arc<eventgrade::Client>>,
    pub x_timeline: Option<Arc<xtimeline::Client>>,
}

pub struct DatabaseWait {
    pub enabled: bool,
    pub deadline: Instant,
    pub retry: Duration,
}

impl Infrastructure {
    pub async fn open(
        config: &RuntimeConfig,
        env: &Env,
        wait: &DatabaseWait,
    ) -> Result<Self, Failure> {
        let (holodex, official) = provider_clients(config)?;
        let pool = open_database(config, env, wait).await?;
        let collector = &config.collector;
        let (helper, rpc, rpc_metrics) = match start_helper(collector, wait.deadline).await {
            Ok(started) => started,
            Err(error) => {
                return Err(with_cleanup(error, close_pool(&pool, wait.deadline).await));
            }
        };
        let mut infra = Self {
            pool,
            helper,
            rpc,
            rpc_metrics,
            holodex,
            official,
            event_grade: None,
            x_timeline: None,
        };
        match infra.open_side_collectors(collector, wait.deadline).await {
            Ok(()) => Ok(infra),
            Err(error) => Err(infra.abandon(error, wait.deadline).await),
        }
    }

    async fn open_side_collectors(
        &mut self,
        collector: &Config,
        deadline: Instant,
    ) -> Result<(), Failure> {
        self.event_grade = open_event_grade(&self.pool, collector, deadline).await?;
        self.x_timeline = open_x_timeline(&self.pool, collector, deadline).await?;
        Ok(())
    }

    pub(crate) async fn abandon(&self, error: Failure, deadline: Instant) -> Failure {
        with_cleanup(error, self.close(deadline).await)
    }

    pub async fn close(&self, deadline: Instant) -> Result<(), Failure> {
        let helper = async {
            self.helper
                .close_before(deadline)
                .await
                .context("close youtube.js helper")
                .err()
        };
        let event_grade = async {
            if let Some(client) = self.event_grade.as_ref() {
                client.close().await;
            }
            None
        };
        let pool = async { close_pool(&self.pool, deadline).await.err() };
        let closed = <[Option<Failure>; 3]>::from(tokio::join!(helper, event_grade, pool));
        Failure::join(closed.into_iter().flatten()).map_or(Ok(()), Err)
    }
}

fn with_cleanup(error: Failure, cleanup: Result<(), Failure>) -> Failure {
    match cleanup {
        Ok(()) => error,
        Err(cleanup) => error.with_note(render(&cleanup)),
    }
}

async fn close_pool(pool: &Pool, deadline: Instant) -> Result<(), Failure> {
    if pool
        .shutdown(deadline.saturating_duration_since(Instant::now()))
        .await
    {
        Ok(())
    } else {
        Err(Failure::new(
            "close collector database: discards did not finish",
        ))
    }
}

pub async fn open_database(
    config: &RuntimeConfig,
    env: &Env,
    wait: &DatabaseWait,
) -> Result<Pool, Failure> {
    if wait.enabled && wait.deadline.saturating_duration_since(Instant::now()) > DATABASE_WAIT_LIMIT
    {
        return Err(Failure::new(
            "database startup wait requires a deadline of at most 90s",
        ));
    }
    let expired = || Failure::new("initialize collector database: startup deadline exceeded");
    loop {
        if Instant::now() >= wait.deadline {
            return Err(expired());
        }
        let opened = timeout_at(
            wait.deadline,
            database::open_runtime(&config.postgres, DATABASE_POOL, env),
        )
        .await
        .map_err(|_| expired())?;
        let error = match opened {
            Ok(pool) if Instant::now() < wait.deadline => return Ok(pool),
            Ok(pool) => {
                return Err(with_cleanup(
                    expired(),
                    close_pool(&pool, wait.deadline).await,
                ));
            }
            Err(error) if wait.enabled && timed_out(&error) => error,
            Err(error) => return Err(Failure::wrap("initialize collector database", error)),
        };
        tracing::warn!(
            reason = "connection_deadline",
            "collector_database_startup_wait"
        );
        let retry = Instant::now() + wait.retry;
        if retry >= wait.deadline {
            sleep_until(wait.deadline).await;
            return Err(Failure::wrap(
                "initialize collector database: startup deadline exceeded",
                error,
            ));
        }
        sleep_until(retry).await;
        if Instant::now() >= wait.deadline {
            return Err(Failure::wrap(
                "initialize collector database: startup deadline exceeded",
                error,
            ));
        }
    }
}

const fn timed_out(error: &DatabaseError) -> bool {
    matches!(error, DatabaseError::Pool(error) if error.is_timeout())
}

type Started = (Arc<Helper>, Arc<Rpc>, Arc<RpcMetrics>);

pub(super) async fn start_helper(
    collector: &Config,
    deadline: Instant,
) -> Result<Started, Failure> {
    let limits = &collector.limits;
    let max_inflight = u16::try_from(collector.policy.youtubejs_max_inflight)
        .map_err(|_| Failure::new("youtube.js max inflight exceeds the helper limit"))?;
    let config = hololive_collector_youtubejs::Config {
        node_path: limits.youtubejs_node_path.clone().into(),
        script_path: limits.youtubejs_script_path.clone().into(),
        runtime_base_dir: None,
        startup_timeout: limits.youtubejs_startup_timeout,
        request_timeout: limits.youtubejs_request_timeout,
        health_timeout: limits.helper_health_timeout,
        shutdown_timeout: limits.youtubejs_shutdown_timeout,
        request_body_limit: DEFAULT_REQUEST_BODY_LIMIT,
        response_body_limit: limits.max_success_response_bytes as u64,
        max_inflight,
        limiter: Some(Arc::new(RateLimiter::new(limits.request_interval))),
    };
    let (helper, rpc) = Helper::start_before(&config, deadline)
        .await
        .map_err(|error| {
            let (cause, cleanup) = error.into_parts();
            let failure = Failure::wrap("start youtube.js helper", cause);
            match cleanup {
                Some(cleanup) => failure.with_note(format!("cleanup: {cleanup}")),
                None => failure,
            }
        })?;
    let metrics = RpcMetrics::new(limits.request_interval);
    let rpc = rpc.with_metrics(Arc::clone(&metrics));
    Ok((Arc::new(helper), Arc::new(rpc), metrics))
}

pub fn transport(
    provider: Provider,
    request_timeout: Duration,
    max_conns: usize,
) -> TransportConfig {
    TransportConfig {
        provider,
        request_timeout,
        connect_timeout: PROVIDER_CONNECT_TIMEOUT,
        response_header_timeout: PROVIDER_HEADER_TIMEOUT.min(request_timeout),
        idle_timeout: PROVIDER_IDLE_TIMEOUT,
        max_conns,
        max_idle_conns: max_conns.min(PROVIDER_MAX_IDLE),
    }
}

type Clients = (Arc<HolodexClient>, Arc<OfficialClient>);

fn provider_clients(config: &RuntimeConfig) -> Result<Clients, Failure> {
    let collector = &config.collector;
    let max_body = collector.limits.max_success_response_bytes as u64;
    let holodex_http = ProviderHttpClient::new(&transport(
        Provider::Holodex,
        config.holodex.timeout,
        collector.policy.holodex_max_inflight,
    ))
    .context("build holodex HTTP client")?;
    let holodex = HolodexClient::new(
        holodex_http,
        &config.holodex.base_url,
        config.holodex.api_key.expose(),
        max_body,
    )
    .context("build holodex collector client")?;
    let official_http = ProviderHttpClient::new(&transport(
        Provider::HololiveOfficial,
        config.official_schedule.timeout,
        collector.policy.official_max_inflight,
    ))
    .context("build official HTTP client")?;
    let official = OfficialClient::new(official_http, &config.official_schedule.base_url, max_body)
        .context("build official schedule collector client")?;
    Ok((Arc::new(holodex), Arc::new(official)))
}

async fn open_event_grade(
    pool: &Pool,
    collector: &Config,
    deadline: Instant,
) -> Result<Option<Arc<eventgrade::Client>>, Failure> {
    if !collector.policy.event_grade_enabled {
        return Ok(None);
    }
    if Instant::now() >= deadline {
        return Err(Failure::new(
            "verify event grade session: startup deadline exceeded",
        ));
    }
    timeout_at(deadline, eventgrade::verify_session(pool))
        .await
        .context("verify event grade session: startup deadline exceeded")?
        .context("verify event grade session")?;
    let client = eventgrade::Client::open(Path::new(&collector.limits.event_grade_secret_file))
        .context("open event grade client")?;
    Ok(Some(Arc::new(client)))
}

async fn open_x_timeline(
    pool: &Pool,
    collector: &Config,
    deadline: Instant,
) -> Result<Option<Arc<xtimeline::Client>>, Failure> {
    let secret = &collector.limits.x_timeline_secret_file;
    if secret.is_empty() {
        return Ok(None);
    }
    if Instant::now() >= deadline {
        return Err(Failure::new(
            "verify X timeline session: startup deadline exceeded",
        ));
    }
    timeout_at(deadline, xtimeline::verify_session(pool))
        .await
        .context("verify X timeline session: startup deadline exceeded")?
        .context("verify X timeline session")?;
    let client = xtimeline::Client::open(Path::new(secret)).context("open X timeline client")?;
    Ok(Some(Arc::new(client)))
}
