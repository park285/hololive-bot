use std::fmt;
use std::path::Path;
use std::time::Duration;

use envutil::Env;
use hololive_shared::postgres::{
    Config, ConfigError, Endpoint, Options, PoolOptions, RuntimeParams, Tls,
};
use hololive_shared::secret::Secret;

const DEFAULT_HOST: &str = "postgres";
const DEFAULT_PORT: &str = "5432";
const DEFAULT_DATABASE: &str = "hololive";
const DEFAULT_MIGRATOR: &str = "hololive_migrator";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);
const UNSUPPORTED: [&str; 13] = [
    "PGSERVICE",
    "PGSERVICEFILE",
    "PGSSLCERT",
    "PGSSLKEY",
    "PGSSLCERTMODE",
    "PGSSLPASSWORD",
    "PGSSLSNI",
    "PGSSLNEGOTIATION",
    "PGTARGETSESSIONATTRS",
    "PGMINPROTOCOLVERSION",
    "PGMAXPROTOCOLVERSION",
    "PGCHANNELBINDING",
    "PGREQUIREAUTH",
];
const CREDENTIAL_SESSION: [(&str, &str); 15] = [
    ("application_name", "hololive-login-role-bootstrap"),
    ("log_statement", "none"),
    ("log_min_duration_statement", "-1"),
    ("log_min_duration_sample", "-1"),
    ("log_transaction_sample_rate", "0"),
    ("log_min_error_statement", "panic"),
    ("log_min_messages", "panic"),
    ("log_parameter_max_length", "0"),
    ("log_parameter_max_length_on_error", "0"),
    ("debug_print_parse", "off"),
    ("debug_print_rewritten", "off"),
    ("debug_print_plan", "off"),
    ("auto_explain.log_min_duration", "-1"),
    ("pg_stat_statements.track", "none"),
    ("track_activities", "off"),
];

#[derive(Debug)]
pub enum ConnectionError {
    NotUtf8(&'static str),
    PasswordRequired,
    Unsupported(&'static str),
    MultipleHosts,
    Port,
    ConnectTimeout,
    SocketRequiresDisable,
    NetworkRequiresVerifyFull,
    Config(ConfigError),
}

impl fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotUtf8(key) => write!(f, "{key} is not valid UTF-8"),
            Self::PasswordRequired => {
                f.write_str("PGPASSWORD (HOLOLIVE_MIGRATOR_PASSWORD) is required")
            }
            Self::Unsupported(key) => write!(f, "{key} is not supported by db-migrate"),
            Self::MultipleHosts => f.write_str("PGHOST must name a single host"),
            Self::Port => f.write_str("PGPORT must be a port number between 1 and 65535"),
            Self::ConnectTimeout => {
                f.write_str("PGCONNECT_TIMEOUT must be a non-negative number of seconds")
            }
            Self::SocketRequiresDisable => {
                f.write_str("unix socket PGHOST requires PGSSLMODE=disable")
            }
            Self::NetworkRequiresVerifyFull => {
                f.write_str("network PGHOST requires PGSSLMODE=verify-full")
            }
            Self::Config(source) => source.fmt(f),
        }
    }
}

impl std::error::Error for ConnectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Config(source) => Some(source),
            _ => None,
        }
    }
}

impl From<ConfigError> for ConnectionError {
    fn from(source: ConfigError) -> Self {
        Self::Config(source)
    }
}

pub(super) fn raw(env: &Env, key: &'static str) -> Result<String, ConnectionError> {
    env.var_os(key)
        .map(|value| value.to_str().map(str::to_owned).ok_or(()))
        .transpose()
        .map_err(|()| ConnectionError::NotUtf8(key))
        .map(Option::unwrap_or_default)
}

pub(super) fn raw_or(
    env: &Env,
    key: &'static str,
    default: &str,
) -> Result<String, ConnectionError> {
    let value = raw(env, key)?;
    Ok(if value.is_empty() {
        default.to_owned()
    } else {
        value
    })
}

pub(super) fn database(env: &Env) -> Result<String, ConnectionError> {
    raw_or(env, "PGDATABASE", DEFAULT_DATABASE)
}

pub(super) fn migrator(env: &Env) -> Result<(Config, Options), ConnectionError> {
    let password = Secret::new(raw(env, "PGPASSWORD")?);
    if password.is_blank() {
        return Err(ConnectionError::PasswordRequired);
    }
    let route = Route::from_env(env)?;
    let mut params = RuntimeParams::default().with_startup_options(&raw(env, "PGOPTIONS")?)?;
    let application = raw(env, "PGAPPNAME")?;
    if !application.is_empty() {
        params = params.set("application_name", &application)?;
    }
    let login = Login {
        user: raw_or(env, "PGUSER", DEFAULT_MIGRATOR)?,
        password,
        database: database(env)?,
    };
    route.connect(login, params)
}

pub(super) struct Login {
    pub(super) user: String,
    pub(super) password: Secret,
    pub(super) database: String,
}

pub(super) fn admin(env: &Env, login: Login) -> Result<(Config, Options), ConnectionError> {
    let route = Route::from_env(env)?;
    let params = CREDENTIAL_SESSION.into_iter().try_fold(
        RuntimeParams::default().with_startup_options(&raw(env, "PGOPTIONS")?)?,
        |params, (name, value)| params.set(name, value),
    )?;
    route.connect(login, params)
}

struct Route {
    endpoint: Endpoint,
    tls: Tls,
    startup_timeout: Duration,
    timezone: String,
}

impl Route {
    fn from_env(env: &Env) -> Result<Self, ConnectionError> {
        if let Some(key) = UNSUPPORTED
            .into_iter()
            .find(|key| env.var_os(key).is_some_and(|value| !value.is_empty()))
        {
            return Err(ConnectionError::Unsupported(key));
        }
        let host = raw_or(env, "PGHOST", DEFAULT_HOST)?;
        if host.contains(',') {
            return Err(ConnectionError::MultipleHosts);
        }
        let port = raw_or(env, "PGPORT", DEFAULT_PORT)?
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or(ConnectionError::Port)?;
        let (endpoint, tls) = transport(env, host, port)?;
        let startup_timeout = match raw(env, "PGCONNECT_TIMEOUT")?.as_str() {
            "" => STARTUP_TIMEOUT,
            seconds => match seconds.parse::<u64>() {
                Ok(0) => STARTUP_TIMEOUT,
                Ok(seconds) => Duration::from_secs(seconds),
                Err(_) => return Err(ConnectionError::ConnectTimeout),
            },
        };
        Ok(Self {
            endpoint,
            tls,
            startup_timeout,
            timezone: raw(env, "PGTZ")?,
        })
    }

    fn connect(
        self,
        login: Login,
        mut params: RuntimeParams,
    ) -> Result<(Config, Options), ConnectionError> {
        if !self.timezone.is_empty() {
            params = params.set("timezone", &self.timezone)?;
        }
        let config = Config {
            endpoint: self.endpoint,
            user: login.user,
            password: Some(login.password),
            database: login.database,
            tls: self.tls,
        };
        let options = Options {
            pool: PoolOptions {
                min_conns: 0,
                max_conns: 1,
                max_lifetime: Duration::from_hours(1),
                lifetime_jitter: Duration::ZERO,
                max_idle: Duration::from_mins(30),
                health_check_period: Duration::from_mins(1),
                acquire_ping_timeout: Duration::from_secs(1),
            },
            startup_ping_timeout: self.startup_timeout,
            runtime_params: params,
            cancel: None,
            acquire: None,
            after_connect: None,
        };
        Ok((config, options))
    }
}

fn transport(env: &Env, host: String, port: u16) -> Result<(Endpoint, Tls), ConnectionError> {
    let mode = raw(env, "PGSSLMODE")?.trim().to_ascii_lowercase();
    if Path::new(&host).is_absolute() {
        if mode != "disable" {
            return Err(ConnectionError::SocketRequiresDisable);
        }
        return Ok((
            Endpoint::Socket {
                directory: host.into(),
                port,
            },
            Tls::Disable,
        ));
    }
    if mode != "verify-full" {
        return Err(ConnectionError::NetworkRequiresVerifyFull);
    }
    let tls = Tls::parse(&mode, &raw(env, "PGSSLROOTCERT")?)?;
    Ok((Endpoint::Tcp { host, port }, tls))
}
