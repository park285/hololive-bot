use std::sync::Arc;

use envutil::Env;
use hololive_alarm_core::config::RuntimeConfig;
use hololive_db::database::{self, RuntimePool};
use hololive_db::postgres::Pool;
use hololive_holodex::Coordination;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::kakaobot;
use hololive_valkey::{SharedDeadline, SlidingWindow, Valkey};
use iris_client::Client;
use tokio::time::Instant;

pub const DATABASE_POOL: RuntimePool<'static> = RuntimePool {
    name: "alarm_worker",
    reserved_conns: 1,
};
const HOSTNAME: &str = "/proc/sys/kernel/hostname";
const ABANDON_CLOSE: std::time::Duration = std::time::Duration::from_secs(5);

pub struct Infrastructure<S> {
    pub pool: Pool,
    pub valkey: Valkey,
    pub iris: Client,
    pub kakao: Option<kakaobot::Sender>,
    pub holodex: S,
}

impl Infrastructure<hololive_holodex::Client> {
    pub async fn open(config: &RuntimeConfig, env: &Env) -> Result<Self, Failure> {
        let pool = database::open_runtime(&config.postgres, DATABASE_POOL, env)
            .await
            .context("build infra module: initialize database")?;
        match connect(config, pool.clone()).await {
            Ok(infra) => Ok(infra),
            Err(error) => {
                let cleanup = close_pool(&pool, Instant::now() + ABANDON_CLOSE)
                    .await
                    .err();
                Err(Failure::join(std::iter::once(error).chain(cleanup))
                    .unwrap_or_else(|| Failure::new("build alarm worker infrastructure")))
            }
        }
    }
}

pub(crate) async fn connect(
    config: &RuntimeConfig,
    pool: Pool,
) -> Result<Infrastructure<hololive_holodex::Client>, Failure> {
    let cache =
        hololive_valkey::Config::try_from(&config.cache).context("build infra module: cache")?;
    let valkey = Valkey::connect(&cache)
        .await
        .context("build infra module: connect cache")?;
    let iris = config
        .iris
        .client()
        .context("init alarm-worker notification egress iris client")?;
    let kakao = kakaobot::Sender::connect(config.kakao_bot_token.expose())
        .context("init alarm-worker kakao official sender")?;
    let holodex = holodex_client(config, &valkey)?;
    Ok(Infrastructure {
        pool,
        valkey,
        iris,
        kakao,
        holodex,
    })
}

fn holodex_client(
    config: &RuntimeConfig,
    valkey: &Valkey,
) -> Result<hololive_holodex::Client, Failure> {
    let settings = &config.holodex;
    let distributed = &settings.config.distributed;
    let coordination = if distributed.enabled {
        let limiter = SlidingWindow::new(valkey, &distributed.key_prefix)
            .context("provide holodex service: distributed rate limiter")?;
        Some(Coordination {
            limiter: Arc::new(limiter),
            state: Arc::new(SharedDeadline::new(valkey)),
        })
    } else {
        None
    };
    let tls = hololive_holodex::platform_tls().context("provide holodex service: TLS")?;
    hololive_holodex::Client::new(
        settings.config.clone(),
        &settings.api_key,
        tls,
        coordination,
    )
    .context("provide holodex service")
}

pub fn instance_id(prefix: &str) -> Result<String, Failure> {
    let host = std::fs::read_to_string(HOSTNAME).context("instance id: hostname")?;
    instance_id_on(prefix, &host)
}

pub(crate) fn instance_id_on(prefix: &str, host: &str) -> Result<String, Failure> {
    let host = host.trim();
    if host.is_empty() {
        return Err(Failure::new("instance id: hostname is empty"));
    }
    Ok(format!("{prefix}:{host}:{}", std::process::id()))
}

pub async fn close_pool(pool: &Pool, deadline: Instant) -> Result<(), Failure> {
    if pool
        .shutdown(deadline.saturating_duration_since(Instant::now()))
        .await
    {
        Ok(())
    } else {
        Err(Failure::new(
            "close alarm worker database: discards did not finish",
        ))
    }
}
