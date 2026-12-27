mod profile;
mod runners;
mod scheduler;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use envutil::Env;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::runtimepolicy::{
    self, NOTIFICATION_EGRESS_ROLE_ENV, NOTIFICATION_EGRESS_ROLE_OWNER,
    NOTIFICATION_SCHEDULER_ROLE_ENV, NOTIFICATION_SCHEDULER_ROLE_OFF,
    NOTIFICATION_SCHEDULER_ROLE_WORKER, POSTGRES_ALARM_WORKER_ROLE_USER, RUNTIME_ALARM_WORKER,
};
use hololive_shared::secret::Secret;
use hololive_shared::settings::{
    CacheSettings, IrisSettings, LoadError, LoggingSettings, NotificationSettings,
    PostgresSettings, ServerSettings, Strict, required_positive_int, validate_server_transports,
};
use hololive_store::template::{SNAPSHOT_DIR_ENV, snapshot_directory};
use iris_client::TransportKind;

use crate::ledger::PUBLISH_CHUNK;

pub use profile::{
    AlarmDispatchPolicy, AlarmDispatchSettings, AlarmWorkerProfile, IDENTITY,
    WORKER_ALARM_DISPATCH, WORKER_YOUTUBE_DELIVERY, YouTubeDeliveryPolicy, YouTubeDeliverySettings,
    decode as decode_profile,
};
pub use runners::{Celebration, DispatchRetention, XSpaces};
pub use scheduler::{SHORT_LINK_ORIGIN, Scheduler};

const MAX_DELIVERIES_PER_BATCH_ENV: &str = "ALARM_DISPATCH_MAX_DELIVERIES_PER_BATCH";
const DEFAULT_MAX_DELIVERIES_PER_BATCH: i64 = 1000;

fn publish_batch(value: i64) -> Result<usize, Failure> {
    usize::try_from(value)
        .ok()
        .filter(|&batch| batch <= PUBLISH_CHUNK)
        .ok_or_else(|| {
            Failure::new(format!(
                "{MAX_DELIVERIES_PER_BATCH_ENV} must be at most {PUBLISH_CHUNK}"
            ))
        })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ownership {
    pub notification_egress_role: String,
    pub notification_scheduler_role: String,
}

#[derive(Clone, Debug)]
pub struct RuntimeConfig {
    pub template_snapshot_dir: PathBuf,
    pub environment: String,
    pub server: ServerSettings,
    pub logging: LoggingSettings,
    pub postgres: PostgresSettings,
    pub cache: CacheSettings,
    pub iris: IrisSettings,
    pub kakao_bot_token: Secret,
    pub holodex: hololive_holodex::Settings,
    pub ownership: Ownership,
    pub profile: AlarmWorkerProfile,
    pub scheduler: Scheduler,
    pub short_link_origin: Option<String>,
    pub retention: DispatchRetention,
    pub max_deliveries_per_batch: usize,
    pub celebration: Option<Celebration>,
    pub x_spaces: Option<XSpaces>,
}

impl RuntimeConfig {
    pub fn load(env: &Env) -> Result<Self, Failure> {
        let config = Self::build(env).context("load alarm worker runtime config")?;
        config.validate().context("validate config")?;
        Ok(config)
    }

    fn build(env: &Env) -> Result<Self, Failure> {
        let mut strict = Strict::new(env);
        let environment = strict.string("APP_ENV", runtimepolicy::ENVIRONMENT_PRODUCTION);
        let api_key = Secret::new(strict.string("API_SECRET_KEY", ""));
        let kakao_bot_token = Secret::new(strict.string("KAKAO_BOT_TOKEN", ""));
        let ownership = Ownership {
            notification_egress_role: strict.string(NOTIFICATION_EGRESS_ROLE_ENV, ""),
            notification_scheduler_role: strict.string(NOTIFICATION_SCHEDULER_ROLE_ENV, ""),
        };
        loaded(strict.finish("load alarm-worker env"))?;
        let sections = Sections::load(env, api_key).context("load alarm-worker sections")?;
        let max_deliveries = required_positive_int(
            env,
            MAX_DELIVERIES_PER_BATCH_ENV,
            DEFAULT_MAX_DELIVERIES_PER_BATCH,
        )
        .and_then(publish_batch)
        .context("load alarm dispatch publish config")?;
        let notification = NotificationSettings::from_env(env).context("load scheduler config")?;
        Ok(Self {
            template_snapshot_dir: snapshot_directory(env.path(SNAPSHOT_DIR_ENV))
                .context("resolve template snapshot directory")?,
            environment,
            server: sections.server,
            logging: sections.logging,
            postgres: sections.postgres,
            cache: sections.cache,
            kakao_bot_token,
            iris: sections.iris,
            holodex: sections.holodex,
            ownership,
            profile: profile::load(env).context("load alarm worker profile")?,
            scheduler: Scheduler::from_env(env, &notification).context("load scheduler config")?,
            short_link_origin: scheduler::short_link_origin(&notification)?,
            retention: DispatchRetention::from_env(env)
                .context("load alarm dispatch retention config")?,
            max_deliveries_per_batch: max_deliveries,
            celebration: runners::celebration(env).context("load celebration runner config")?,
            x_spaces: runners::x_spaces(env).context("load X spaces config")?,
        })
    }

    pub fn validate(&self) -> Result<(), Failure> {
        self.validate_postgres().context("validate postgres")?;
        self.validate_server().context("validate server runtime")?;
        self.validate_egress().context("validate egress")?;
        self.validate_ownership()
            .context("validate alarm worker ownership")?;
        if !self.production() {
            return Ok(());
        }
        self.profile
            .validate_production()
            .context("validate production alarm executors")
    }

    fn production(&self) -> bool {
        runtimepolicy::is_production(&self.environment)
    }

    fn validate_postgres(&self) -> Result<(), Failure> {
        let postgres = &self.postgres;
        if postgres.pool_max_conns < 2 {
            return Err(Failure::new(
                "POSTGRES_POOL_MAX_CONNS must be at least 2 to reserve alarm control capacity",
            ));
        }
        if !(0..=postgres.pool_max_conns).contains(&postgres.pool_min_conns) {
            return Err(Failure::new(
                "POSTGRES_POOL_MIN_CONNS must be nonnegative and not exceed POSTGRES_POOL_MAX_CONNS",
            ));
        }
        if postgres.user.trim() != POSTGRES_ALARM_WORKER_ROLE_USER {
            return Err(Failure::new(format!(
                "{RUNTIME_ALARM_WORKER} requires POSTGRES_USER={POSTGRES_ALARM_WORKER_ROLE_USER}"
            )));
        }
        runtimepolicy::validate_postgres_ssl_mode(
            &self.environment,
            &postgres.ssl_mode,
            &postgres.socket_path,
        )
        .context("validate postgres SSL mode")
    }

    fn validate_server(&self) -> Result<(), Failure> {
        if !(1..=i64::from(u16::MAX)).contains(&self.server.port) {
            return Err(Failure::new("SERVER_PORT must be between 1 and 65535"));
        }
        validate_server_transports(&self.server).context("validate server transports")?;
        runtimepolicy::validate_api_secret_key(&self.environment, self.server.api_key.expose())
            .context("validate API secret key")
    }

    fn validate_egress(&self) -> Result<(), Failure> {
        self.iris
            .validate()
            .context("validate iris client inputs")?;
        if self.iris.transport == TransportKind::Http1 {
            return Err(Failure::new(
                "IRIS_TRANSPORT=http1 only serves loopback health probes; alarm-worker replies require h3",
            ));
        }
        self.holodex.validate().context("validate holodex config")
    }

    fn validate_ownership(&self) -> Result<(), Failure> {
        let egress = &self.ownership.notification_egress_role;
        let scheduler = &self.ownership.notification_scheduler_role;
        runtimepolicy::validate_notification_role_env_values(egress, scheduler)
            .context("validate notification role env values")?;
        if !self.production() {
            return Ok(());
        }
        runtimepolicy::require_notification_role_env(
            RUNTIME_ALARM_WORKER,
            NOTIFICATION_EGRESS_ROLE_ENV,
            egress,
            &[NOTIFICATION_EGRESS_ROLE_OWNER],
        )
        .context("require notification egress role env")?;
        runtimepolicy::require_notification_role_env(
            RUNTIME_ALARM_WORKER,
            NOTIFICATION_SCHEDULER_ROLE_ENV,
            scheduler,
            &[
                NOTIFICATION_SCHEDULER_ROLE_WORKER,
                NOTIFICATION_SCHEDULER_ROLE_OFF,
            ],
        )
        .context("require notification scheduler role env")
    }
}

struct Sections {
    server: ServerSettings,
    logging: LoggingSettings,
    postgres: PostgresSettings,
    cache: CacheSettings,
    iris: IrisSettings,
    holodex: hololive_holodex::Settings,
}

impl Sections {
    fn load(env: &Env, api_key: Secret) -> Result<Self, Failure> {
        let parts = (
            loaded(ServerSettings::from_env(env, api_key)),
            loaded(LoggingSettings::from_env(env)),
            loaded(PostgresSettings::from_env(env)),
            CacheSettings::from_env(env),
            loaded(IrisSettings::from_env(env)),
            hololive_holodex::Settings::from_env(env),
        );
        match parts {
            (Ok(server), Ok(logging), Ok(postgres), Ok(cache), Ok(iris), Ok(holodex)) => Ok(Self {
                server,
                logging,
                postgres,
                cache,
                iris,
                holodex,
            }),
            (server, logging, postgres, cache, iris, holodex) => {
                let failures = [
                    server.err(),
                    logging.err(),
                    postgres.err(),
                    cache.err(),
                    iris.err(),
                    holodex.err(),
                ];
                Err(Failure::join(failures.into_iter().flatten())
                    .unwrap_or_else(|| Failure::new("alarm-worker settings are incomplete")))
            }
        }
    }
}

fn loaded<T>(result: Result<T, LoadError>) -> Result<T, Failure> {
    result.map_err(|error| Failure::new(error.to_string()))
}
