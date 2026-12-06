use std::fmt;
use std::time::Duration;

use envutil::Env;
use hololive_shared::database;
use hololive_shared::postgres::{Config, Direct, RuntimeParams, Statement, Tls, Transaction};
use hololive_shared::runtimepolicy::postgres_collector_role_user;
use hololive_shared::settings::PostgresSettings;

const CHECK_TIMEOUT: Duration = Duration::from_secs(35);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const APPLICATION_NAME: &str = "hololive-collector-database-check";
const INSTANCE_ENV: &str = "COLLECTOR_INSTANCE_ID";
const LIBPQ_PREFIX: &str = "PG";
const ALLOWED_LIBPQ: &str = "PGAPPNAME";
const DATABASE: &str = "hololive";
const SSL_MODE: &str = "verify-full";
const QUERY_EXEC_MODE: &str = "cache_statement";
const CENTRAL_ADDRESS: &str = "100.100.1.8";
const CENTRAL_TLS_PORT: i64 = 5433;
const HOST_CA: &str = "/etc/stack-secrets/hololive-bot/certs/postgres-ca.pem";
const CONTAINER_CA: &str = "/run/hololive-bot/certs/postgres-ca.pem";
const SESSION_LIMITS: Statement =
    Statement::asset(include_str!("queries/read_only_session_limits.sql"));
const VERIFY_SESSION: Statement =
    Statement::asset(include_str!("queries/verify_database_session.sql"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckError {
    UnexpectedLibpqEnv,
    Settings,
    Configuration,
    Connect,
    Transaction,
    Limits,
    Identity,
    Rollback,
    TimedOut,
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnexpectedLibpqEnv => "unexpected libpq environment",
            Self::Settings => "invalid collector database settings",
            Self::Configuration => "invalid database connection configuration",
            Self::Connect => "database connection failed",
            Self::Transaction => "read-only transaction failed",
            Self::Limits => "read-only transaction limits failed",
            Self::Identity => "database backend identity check failed",
            Self::Rollback => "read-only transaction rollback failed",
            Self::TimedOut => "database endpoint check timed out",
        })
    }
}

impl std::error::Error for CheckError {}

struct Endpoint {
    host: &'static str,
    port: i64,
    ca: &'static str,
}

const fn endpoint(instance: &str) -> Option<Endpoint> {
    let (host, port, ca) = match instance.as_bytes() {
        b"collector-a" => (CENTRAL_ADDRESS, CENTRAL_TLS_PORT, HOST_CA),
        b"collector-b" | b"collector-d" => (CENTRAL_ADDRESS, CENTRAL_TLS_PORT, CONTAINER_CA),
        b"collector-c" => ("holo-postgres", 5432, CONTAINER_CA),
        _ => return None,
    };
    Some(Endpoint { host, port, ca })
}

pub fn allowed(instance: &str, db: &PostgresSettings) -> bool {
    let (Some(role), Some(endpoint)) = (postgres_collector_role_user(instance), endpoint(instance))
    else {
        return false;
    };
    db.user == role
        && db.database == DATABASE
        && db.socket_path.is_empty()
        && !db.password.is_empty()
        && db.ssl_mode == SSL_MODE
        && db.query_exec_mode == QUERY_EXEC_MODE
        && db.host == endpoint.host
        && db.port == endpoint.port
        && db.ssl_root_cert == endpoint.ca
}

pub async fn check(env: &Env, env_names: &[String]) -> Result<(), CheckError> {
    let (config, role) = settings(env, env_names)?;
    tokio::time::timeout(CHECK_TIMEOUT, prove(&config, role))
        .await
        .unwrap_or(Err(CheckError::TimedOut))
}

pub(super) fn settings(
    env: &Env,
    env_names: &[String],
) -> Result<(Config, &'static str), CheckError> {
    if env_names
        .iter()
        .any(|name| name.starts_with(LIBPQ_PREFIX) && name != ALLOWED_LIBPQ)
    {
        return Err(CheckError::UnexpectedLibpqEnv);
    }
    let instance = match env.require(INSTANCE_ENV) {
        Ok(value) => value.to_owned(),
        Err(envutil::Error::Missing { .. }) => String::new(),
        Err(_) => return Err(CheckError::Settings),
    };
    let db = PostgresSettings::endpoint_from_env(env).map_err(|_| CheckError::Settings)?;
    let role = postgres_collector_role_user(&instance)
        .filter(|_| allowed(&instance, &db))
        .ok_or(CheckError::Settings)?;
    let config = database::config(&db).map_err(|_| CheckError::Configuration)?;
    if !matches!(config.tls, Tls::VerifyFull { .. }) {
        return Err(CheckError::Configuration);
    }
    Ok((config, role))
}

pub async fn prove(config: &Config, role: &str) -> Result<(), CheckError> {
    let params = RuntimeParams::default()
        .set("application_name", APPLICATION_NAME)
        .map_err(|_| CheckError::Configuration)?;
    let mut direct = Direct::connect(config, &params, CONNECT_TIMEOUT)
        .await
        .map_err(|_| CheckError::Connect)?;
    let outcome = verify(&mut direct, role).await;
    direct.close().await;
    outcome
}

async fn verify(direct: &mut Direct, role: &str) -> Result<(), CheckError> {
    let tx = direct
        .client()
        .build_transaction()
        .read_only(true)
        .start()
        .await
        .map_err(|_| CheckError::Transaction)?;
    let proof = session_verified(&tx, role).await.and_then(|verified| {
        if verified {
            Ok(())
        } else {
            Err(CheckError::Identity)
        }
    });
    let rollback = tx.rollback().await.map_err(|_| CheckError::Rollback);
    proof.and(rollback)
}

pub(super) async fn session_verified(tx: &Transaction<'_>, role: &str) -> Result<bool, CheckError> {
    tx.batch_execute(SESSION_LIMITS.sql())
        .await
        .map_err(|_| CheckError::Limits)?;
    tx.query_one(VERIFY_SESSION.sql(), &[&role])
        .await
        .and_then(|row| row.try_get::<_, bool>(0))
        .map_err(|_| CheckError::Identity)
}
