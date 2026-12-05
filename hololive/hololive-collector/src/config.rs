mod collector;
mod profile;
#[cfg(test)]
pub(crate) mod tests;

use std::fs::File;
use std::time::Duration;

use envutil::Env;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::runtimepolicy::{
    self, NOTIFICATION_EGRESS_ROLE_ENV, NOTIFICATION_EGRESS_ROLE_OFF,
    NOTIFICATION_SCHEDULER_ROLE_ENV, RUNTIME_COLLECTOR,
};
use hololive_shared::secret::Secret;
use hololive_shared::settings::{
    HOLODEX_DEFAULT_BASE_URL, HOLODEX_DEFAULT_TIMEOUT, LoadError, LoggingSettings,
    OFFICIAL_SCHEDULE_DEFAULT_BASE_URL, OFFICIAL_SCHEDULE_DEFAULT_TIMEOUT, PostgresSettings,
    ServerSettings, Strict, Unit, strict_duration_unit,
};
use workercontract::LoadedProfile;

pub use collector::{Config, EnvLimits, WorkerPolicy, validate_instance};
pub use profile::{CollectionSettings, IDENTITY, WORKER_COLLECTION, decode as decode_profile};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ownership {
    pub runtime_allowed: bool,
    pub notification_egress_role: String,
    pub notification_scheduler_role: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provider {
    pub base_url: String,
    pub api_key: Secret,
    pub timeout: Duration,
}

#[derive(Clone, Debug)]
pub struct RuntimeConfig {
    pub environment: String,
    pub server: ServerSettings,
    pub logging: LoggingSettings,
    pub postgres: PostgresSettings,
    pub ownership: Ownership,
    pub profile: LoadedProfile,
    pub collector: Config,
    pub holodex: Provider,
    pub official_schedule: Provider,
}

pub fn load_profile(env: &Env) -> Result<(LoadedProfile, WorkerPolicy), Failure> {
    profile::load(env).context("load collector worker profile")
}

impl RuntimeConfig {
    pub fn load(env: &Env) -> Result<Self, Failure> {
        let config = Self::build(env).context("load collector runtime")?;
        config.validate().context("config validation failed")?;
        Ok(config)
    }

    fn build(env: &Env) -> Result<Self, Failure> {
        let (profile, policy) = load_profile(env)?;
        let (instance_id, limits) = collector_env(env).context("load collector config")?;
        let ownership = ownership(env).context("load collector runtime ownership config")?;
        let mut strict = Strict::new(env);
        let api_key = Secret::new(strict.string("METRICS_API_KEY", ""));
        let environment = strict.string("APP_ENV", runtimepolicy::ENVIRONMENT_PRODUCTION);
        loaded(strict.finish("load collector env"))?;
        let settings = Settings::load(env, api_key).context("load collector env")?;
        Ok(Self {
            environment,
            server: settings.server,
            logging: settings.logging,
            postgres: settings.postgres,
            ownership,
            profile,
            collector: Config {
                instance_id,
                policy,
                limits,
            },
            holodex: settings.holodex,
            official_schedule: settings.official_schedule,
        })
    }

    pub fn validate(&self) -> Result<(), Failure> {
        self.validate_server().context("validate server")?;
        self.validate_ownership().context("validate ownership")?;
        self.validate_postgres().context("validate postgres")?;
        self.validate_providers().context("validate providers")?;
        self.collector
            .validate()
            .context("apply collector: validate")
    }

    fn production(&self) -> bool {
        runtimepolicy::is_production(&self.environment)
    }

    fn validate_server(&self) -> Result<(), Failure> {
        if !(1..=i64::from(u16::MAX)).contains(&self.server.port) {
            return Err(Failure::new("SERVER_PORT must be between 1 and 65535"));
        }
        hololive_shared::settings::validate_server_transports(&self.server)
            .context("validate server transports")?;
        if self.production() && self.server.api_key.is_blank() {
            return Err(Failure::new("METRICS_API_KEY is required in production"))
                .context("validate metrics API key");
        }
        Ok(())
    }

    fn validate_ownership(&self) -> Result<(), Failure> {
        if !self.ownership.runtime_allowed {
            return Err(Failure::new(
                "collector runtime disabled: set COLLECTOR_RUNTIME_ALLOWED=true on the owning host",
            ))
            .context("validate collector ownership flags");
        }
        runtimepolicy::validate_no_notification_egress_ownership(
            RUNTIME_COLLECTOR,
            &self.ownership.notification_egress_role,
            &self.ownership.notification_scheduler_role,
        )
        .context("validate collector egress ownership")?;
        if !self.production() {
            return Ok(());
        }
        runtimepolicy::require_notification_role_env(
            RUNTIME_COLLECTOR,
            NOTIFICATION_EGRESS_ROLE_ENV,
            &self.ownership.notification_egress_role,
            &[NOTIFICATION_EGRESS_ROLE_OFF],
        )
        .context("validate production collector ownership")
    }

    fn validate_postgres(&self) -> Result<(), Failure> {
        let postgres = &self.postgres;
        if postgres.pool_max_conns < 2 {
            return Err(Failure::new(
                "POSTGRES_POOL_MAX_CONNS must be at least 2 to reserve collector control capacity",
            ));
        }
        if !(0..=postgres.pool_max_conns).contains(&postgres.pool_min_conns) {
            return Err(Failure::new(
                "POSTGRES_POOL_MIN_CONNS must be between 0 and POSTGRES_POOL_MAX_CONNS",
            ));
        }
        self.validate_postgres_user()
            .context("validate collector postgres user")?;
        runtimepolicy::validate_postgres_ssl_mode(
            &self.environment,
            &postgres.ssl_mode,
            &postgres.socket_path,
        )
        .context("validate postgres SSL mode")?;
        if !self.production() {
            return Ok(());
        }
        if postgres.password.is_blank() {
            return Err(Failure::new(format!(
                "{RUNTIME_COLLECTOR} production requires POSTGRES_PASSWORD"
            )));
        }
        if !postgres.socket_path.is_empty() {
            return Ok(());
        }
        readable_root_cert(&postgres.ssl_root_cert)
            .context("validate readable postgres SSL root cert")
    }

    fn validate_postgres_user(&self) -> Result<(), Failure> {
        validate_instance(&self.collector.instance_id)?;
        let want = runtimepolicy::postgres_collector_role_user(&self.collector.instance_id)
            .ok_or_else(|| {
                Failure::new("collector requires a supported collector database identity")
            })?;
        if self.postgres.user.trim() != want {
            return Err(Failure::new(format!(
                "{RUNTIME_COLLECTOR} requires POSTGRES_USER={want}"
            )));
        }
        Ok(())
    }

    fn validate_providers(&self) -> Result<(), Failure> {
        runtimepolicy::validate_holodex_api_key(self.holodex.api_key.expose())
            .context("validate holodex API key")?;
        positive(
            self.holodex.timeout,
            "HOLODEX_TIMEOUT_SECONDS must be positive",
        )
        .context("validate holodex timeout")?;
        runtimepolicy::validate_official_schedule_base_url(&self.official_schedule.base_url)
            .context("validate official schedule base URL")?;
        positive(
            self.official_schedule.timeout,
            "OFFICIAL_SCHEDULE_TIMEOUT_SECONDS must be positive",
        )
        .context("validate official schedule timeout")
    }
}

struct Settings {
    server: ServerSettings,
    logging: LoggingSettings,
    postgres: PostgresSettings,
    holodex: Provider,
    official_schedule: Provider,
}

impl Settings {
    fn load(env: &Env, api_key: Secret) -> Result<Self, Failure> {
        let parts = (
            loaded(ServerSettings::from_env(env, api_key)),
            loaded(LoggingSettings::from_env(env)),
            loaded(PostgresSettings::from_env(env)),
            holodex(env),
            official_schedule(env),
        );
        match parts {
            (Ok(server), Ok(logging), Ok(postgres), Ok(holodex), Ok(official_schedule)) => {
                Ok(Self {
                    server,
                    logging,
                    postgres,
                    holodex,
                    official_schedule,
                })
            }
            (server, logging, postgres, holodex, official) => {
                let failures = [
                    server.err(),
                    logging.err(),
                    postgres.err(),
                    holodex.err(),
                    official.err(),
                ];
                Err(Failure::join(failures.into_iter().flatten())
                    .unwrap_or_else(|| Failure::new("collector settings are incomplete")))
            }
        }
    }
}

fn loaded<T>(result: Result<T, LoadError>) -> Result<T, Failure> {
    result.map_err(|error| Failure::new(error.to_string()))
}

fn positive(timeout: Duration, message: &'static str) -> Result<(), Failure> {
    if timeout.is_zero() {
        return Err(Failure::new(message));
    }
    Ok(())
}

fn readable_root_cert(path: &str) -> Result<(), Failure> {
    let path = path.trim();
    if path.is_empty() {
        return Err(Failure::new(
            "POSTGRES_SSLROOTCERT is required in production",
        ));
    }
    File::open(path)
        .map(drop)
        .context("POSTGRES_SSLROOTCERT is not readable")
}

fn collector_env(env: &Env) -> Result<(String, EnvLimits), Failure> {
    let mut strict = Strict::new(env);
    let instance_id = strict.string("COLLECTOR_INSTANCE_ID", "");
    loaded(strict.finish("load collector instance"))?;
    Ok((instance_id.trim().to_owned(), EnvLimits::from_env(env)?))
}

fn ownership(env: &Env) -> Result<Ownership, Failure> {
    let mut strict = Strict::new(env);
    let ownership = Ownership {
        runtime_allowed: strict.bool("COLLECTOR_RUNTIME_ALLOWED", false),
        notification_egress_role: strict.string(NOTIFICATION_EGRESS_ROLE_ENV, ""),
        notification_scheduler_role: strict.string(NOTIFICATION_SCHEDULER_ROLE_ENV, ""),
    };
    loaded(strict.finish("read bool env"))?;
    Ok(ownership)
}

fn holodex(env: &Env) -> Result<Provider, Failure> {
    provider(
        env,
        ["HOLODEX_BASE_URL", "HOLODEX_TIMEOUT_SECONDS"],
        HOLODEX_DEFAULT_BASE_URL,
        HOLODEX_DEFAULT_TIMEOUT,
    )
    .and_then(|mut provider| {
        let mut strict = Strict::new(env);
        provider.api_key = Secret::new(strict.string("HOLODEX_API_KEY", ""));
        loaded(strict.finish("load holodex API key"))?;
        Ok(provider)
    })
    .context("load holodex config")
}

fn official_schedule(env: &Env) -> Result<Provider, Failure> {
    provider(
        env,
        [
            "OFFICIAL_SCHEDULE_BASE_URL",
            "OFFICIAL_SCHEDULE_TIMEOUT_SECONDS",
        ],
        OFFICIAL_SCHEDULE_DEFAULT_BASE_URL,
        OFFICIAL_SCHEDULE_DEFAULT_TIMEOUT,
    )
    .context("load official schedule config")
}

fn provider(
    env: &Env,
    [url_key, timeout_key]: [&str; 2],
    url: &str,
    timeout: Duration,
) -> Result<Provider, Failure> {
    let default = time::Duration::try_from(timeout).unwrap_or(time::Duration::MAX);
    let timeout = strict_duration_unit(env, timeout_key, default, Unit::Seconds)
        .map_err(|error| Failure::new(error.to_string()))?;
    let mut strict = Strict::new(env);
    let base_url = strict.string(url_key, url);
    loaded(strict.finish("load provider base URL"))?;
    Ok(Provider {
        base_url,
        api_key: Secret::default(),
        timeout: Duration::try_from(timeout).unwrap_or_default(),
    })
}
