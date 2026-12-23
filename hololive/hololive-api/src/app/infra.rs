use std::sync::Arc;
use std::time::Duration;

use envutil::Env;
use hololive_api_shared::acl::Acl;
use hololive_api_shared::officialidentity::Directory;
use hololive_db::database::{self, RuntimePool};
use hololive_db::postgres::Pool;
use hololive_holodex::{Coordination, DistributedRateLimit, official};
use hololive_shared::failure::{Context, Failure};
use hololive_shared::settings::{OfficialScheduleSettings, PostgresSettings};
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
    let coordination = build_coordination(&settings.config.distributed, valkey);
    let tls = hololive_shared::tls::platform_client_config().context("build Holodex TLS config")?;
    let client = Arc::new(
        hololive_holodex::Client::new(
            settings.config.clone(),
            &settings.api_key,
            tls,
            coordination,
        )
        .context("build Holodex client")?,
    );
    let parallelism = usize::try_from(config.bot.holodex_org_parallelism)
        .unwrap_or(1)
        .max(1);
    let roster = Roster::load(bot_pool)
        .await
        .context("load roster for official schedule source")?;
    let official_cfg = to_official_config(&config.bot.official_schedule)?;
    let official_tls = hololive_shared::tls::platform_client_config()
        .context("build official schedule TLS config")?;
    let official = official::Official::new(official_cfg, roster, official_tls)
        .context("build official schedule source")?;
    Ok(Arc::new(
        hololive_holodex::Provider::new(client, parallelism)
            .with_cache(Arc::clone(valkey) as Arc<dyn hololive_holodex::Cache>)
            .with_official(official),
    ))
}

fn build_coordination(distributed: &DistributedRateLimit, valkey: &Valkey) -> Option<Coordination> {
    distributed.enabled.then(|| Coordination {
        limiter: Arc::new(SlidingWindow::new(valkey, &distributed.key_prefix)),
        state: Arc::new(valkey.clone()),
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
