use std::sync::Arc;
use std::time::Duration;

use envutil::Env;
use hololive_api_shared::acl::Acl;
use hololive_api_shared::officialidentity::Directory;
use hololive_db::database::{self, RuntimePool};
use hololive_db::postgres::Pool;
use hololive_holodex::{Coordination, official};
use hololive_shared::failure::{Context, Failure};
use hololive_shared::settings::{HolodexSettings, OfficialScheduleSettings, PostgresSettings};
use hololive_store::member::Roster;
use hololive_valkey::{SlidingWindow, Valkey};
use tokio::time::Instant;

use crate::config::RuntimeConfig;
use crate::shutdown::POOL_CLOSE_BUDGET;

pub const BOT_POOL: RuntimePool<'static> = RuntimePool {
    name: "bot",
    reserved_conns: 0,
};
pub const ADMIN_POOL: RuntimePool<'static> = RuntimePool {
    name: "admin",
    reserved_conns: 0,
};
pub const YOUTUBE_POOL: RuntimePool<'static> = RuntimePool {
    name: "youtube_plane",
    reserved_conns: 1,
};

const ABANDON_CLOSE: Duration = Duration::from_secs(5);

pub struct Infrastructure {
    pub bot_pool: Pool,
    pub admin_pool: Pool,
    pub youtube_pool: Pool,
    pub valkey: Arc<Valkey>,
    pub acl: Arc<Acl>,
    pub directory: Arc<Directory>,
    pub holodex: Arc<hololive_holodex::Provider>,
}

impl Infrastructure {
    pub async fn open(config: &RuntimeConfig, env: &Env) -> Result<Self, Failure> {
        let (bot_pool, admin_pool, youtube_pool) = open_pools(config, env).await?;
        match connect_shared(config, &bot_pool).await {
            Ok((valkey, acl, directory, holodex)) => Ok(Self {
                bot_pool,
                admin_pool,
                youtube_pool,
                valkey,
                acl,
                directory,
                holodex,
            }),
            Err(error) => {
                close_pools(&[youtube_pool, admin_pool, bot_pool], ABANDON_CLOSE).await;
                Err(error)
            }
        }
    }

    pub async fn close(self, deadline: Instant) -> Result<(), Failure> {
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .min(POOL_CLOSE_BUDGET);
        let close = |name: &'static str, pool: Pool| async move {
            (!pool.shutdown(remaining).await)
                .then(|| Failure::new(format!("close {name} database pool timed out")))
        };
        let closed: [Option<Failure>; 3] = tokio::join!(
            close("bot", self.bot_pool),
            close("admin", self.admin_pool),
            close("youtube_plane", self.youtube_pool),
        )
        .into();
        Failure::join(closed.into_iter().flatten()).map_or(Ok(()), Err)
    }
}

pub fn youtube_postgres_settings(config: &RuntimeConfig) -> Result<PostgresSettings, Failure> {
    let mut settings = config.bot.postgres.clone();
    settings.pool_min_conns = i64::try_from(config.youtube.pool.min_conns)
        .map_err(|_| Failure::new("youtube postgres min_conns overflows i64"))?;
    settings.pool_max_conns = i64::try_from(config.youtube.pool.max_conns)
        .map_err(|_| Failure::new("youtube postgres max_conns overflows i64"))?;
    Ok(settings)
}

async fn connect_shared(
    config: &RuntimeConfig,
    bot_pool: &Pool,
) -> Result<
    (
        Arc<Valkey>,
        Arc<Acl>,
        Arc<Directory>,
        Arc<hololive_holodex::Provider>,
    ),
    Failure,
> {
    let cache_cfg = hololive_valkey::Config::try_from(&config.bot.valkey)
        .context("build valkey cache config")?;
    let valkey = Arc::new(
        Valkey::connect(&cache_cfg)
            .await
            .context("connect shared valkey")?,
    );
    let acl = Arc::new(
        Acl::load(bot_pool.clone(), &config.bot.kakao)
            .await
            .context("load ACL service")?,
    );
    let directory = Arc::new(Directory::new(bot_pool.clone()));
    let holodex = build_holodex_provider(config, bot_pool, &valkey).await?;
    Ok((valkey, acl, directory, holodex))
}

async fn build_holodex_provider(
    config: &RuntimeConfig,
    bot_pool: &Pool,
    valkey: &Arc<Valkey>,
) -> Result<Arc<hololive_holodex::Provider>, Failure> {
    let settings = &config.bot.holodex;
    let holodex_cfg = to_holodex_config(settings)?;
    let coordination = build_coordination(settings, valkey);
    let tls = hololive_holodex::platform_tls().context("build Holodex TLS config")?;
    let client = Arc::new(
        hololive_holodex::Client::new(holodex_cfg, &settings.api_key, tls, coordination)
            .context("build Holodex client")?,
    );
    let parallelism = usize::try_from(settings.concurrency.org_all_parallelism)
        .unwrap_or(1)
        .max(1);
    let roster = Roster::load(bot_pool)
        .await
        .context("load roster for official schedule source")?;
    let official_cfg = to_official_config(&config.bot.official_schedule)?;
    let official_tls =
        hololive_holodex::platform_tls().context("build official schedule TLS config")?;
    let official = official::Official::new(official_cfg, roster, official_tls)
        .context("build official schedule source")?;
    Ok(Arc::new(
        hololive_holodex::Provider::new(client, parallelism)
            .with_cache(Arc::clone(valkey) as Arc<dyn hololive_holodex::Cache>)
            .with_official(official),
    ))
}

fn build_coordination(settings: &HolodexSettings, valkey: &Valkey) -> Option<Coordination> {
    let distributed = &settings.distributed_rate_limit;
    distributed.enabled.then(|| Coordination {
        limiter: Arc::new(SlidingWindow::new(valkey, &distributed.key_prefix)),
        state: Arc::new(valkey.clone()),
    })
}

fn to_holodex_config(settings: &HolodexSettings) -> Result<hololive_holodex::Config, Failure> {
    let defaults = hololive_holodex::Config::default();
    let max_retry_attempts = u32::try_from(settings.max_retry_attempts)
        .map_err(|_| Failure::new("HOLODEX_MAX_RETRY_ATTEMPTS must be non-negative"))?;
    let max_idle_conns_per_host = usize::try_from(settings.transport.max_idle_conns_per_host)
        .map_err(|_| Failure::new("HOLODEX_MAX_IDLE_CONNS_PER_HOST must be non-negative"))?;
    let max_concurrent_requests = usize::try_from(settings.concurrency.max_concurrent_requests)
        .map_err(|_| Failure::new("HOLODEX_MAX_CONCURRENT_REQUESTS must be non-negative"))?;
    Ok(hololive_holodex::Config {
        base_url: settings.base_url.clone(),
        timeout: settings.timeout,
        per_attempt_timeout: settings.per_attempt_timeout,
        max_retry_attempts,
        max_idle_conns_per_host,
        idle_conn_timeout: settings.transport.idle_conn_timeout,
        max_concurrent_requests,
        request_delay: settings.concurrency.request_delay,
        distributed: hololive_holodex::DistributedRateLimit {
            enabled: settings.distributed_rate_limit.enabled,
            limit: settings.distributed_rate_limit.limit,
            window: settings.distributed_rate_limit.window,
            key_prefix: settings.distributed_rate_limit.key_prefix.clone(),
            bucket_base: settings.distributed_rate_limit.bucket_base.clone(),
        },
        max_response_body_bytes: defaults.max_response_body_bytes,
    })
}

fn to_official_config(settings: &OfficialScheduleSettings) -> Result<official::Config, Failure> {
    let max_response_body_bytes =
        u64::try_from(settings.max_response_body_bytes).map_err(|_| {
            Failure::new("OFFICIAL_SCHEDULE_MAX_RESPONSE_BODY_BYTES must not be negative")
        })?;
    Ok(official::Config {
        base_url: settings.base_url.clone(),
        timeout: settings.timeout,
        page_cache_ttl: settings.page_cache_ttl,
        max_response_body_bytes,
    }
    .normalized())
}

async fn open_pools(config: &RuntimeConfig, env: &Env) -> Result<(Pool, Pool, Pool), Failure> {
    let bot_pool = database::open_runtime(&config.bot.postgres, BOT_POOL, env)
        .await
        .context("open bot database pool")?;
    let admin_pool = match database::open_runtime(&config.admin.postgres, ADMIN_POOL, env).await {
        Ok(pool) => pool,
        Err(error) => {
            close_pools(&[bot_pool], ABANDON_CLOSE).await;
            return Err(Failure::wrap("open admin database pool", error));
        }
    };
    let yt_settings = youtube_postgres_settings(config)?;
    let youtube_pool = match database::open_runtime(&yt_settings, YOUTUBE_POOL, env).await {
        Ok(pool) => pool,
        Err(error) => {
            close_pools(&[admin_pool, bot_pool], ABANDON_CLOSE).await;
            return Err(Failure::wrap("open youtube database pool", error));
        }
    };
    Ok((bot_pool, admin_pool, youtube_pool))
}

async fn close_pools(pools: &[Pool], budget: Duration) {
    for pool in pools {
        let _ = pool.shutdown(budget).await;
    }
}
