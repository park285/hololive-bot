mod args;
mod bootstrap;
mod connection;
mod logging;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::io::Write;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use envutil::Env;
use hololive_shared::migration::LoadError;
use hololive_shared::postgres::{self, Pool};

use crate::migration_runner::{self, BoxError, Mode};
use crate::migrations;

pub use args::{ArgsError, Invocation, parse};
pub use bootstrap::BootstrapError;
pub use connection::ConnectionError;
pub use logging::TextLog;

const SHUTDOWN_DRAIN: Duration = Duration::from_secs(5);
pub const USAGE: &str = "usage: db-migrate [flags]

flags:
  --check                        read-only verification of the complete migration head; fail when a migration is pending
  --configure-login-roles        configure login roles on a verified, already initialized database
  --initialize                   initialize an empty database
  --schema-only                  apply pending transactional migrations to a verified lineage using the protected endpoint
  --statement-timeout <duration> per-statement maintenance limit (default 4m, maximum 10m)
";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Args(#[source] ArgsError),
    #[error("configure-login-roles requires POSTGRES_ADMIN_PASSWORD")]
    AdminPasswordRequired,
    #[error("postgres conn string: {0}")]
    ConnString(#[source] ConnectionError),
    #[error("open postgres pool: {0}")]
    Open(#[source] postgres::Error),
    #[error("run: load migrations: {0}")]
    Load(#[source] LoadError),
    #[error("run: {0}")]
    Run(#[source] migration_runner::Error),
    #[error("{0}")]
    Bootstrap(#[source] BootstrapError),
    #[error("interrupted by a stop signal or the 15m command deadline")]
    Interrupted,
}

#[derive(Default)]
pub struct Pools(Mutex<Vec<Pool>>);

impl Pools {
    fn track(&self, pool: &Pool) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(pool.clone());
    }

    async fn shutdown(&self, limit: Duration) {
        let pools = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        for pool in pools {
            pool.shutdown(limit).await;
        }
    }
}

pub struct Command<'a> {
    pub args: &'a [String],
    pub env: &'a Env,
    pub deployment_only: bool,
}

pub async fn run(
    command: Command<'_>,
    stop: impl Future<Output = ()>,
    out: &mut impl Write,
) -> Result<(), Error> {
    let env = command.env;
    let invocation = parse(command.args, command.deployment_only).map_err(Error::Args)?;
    let pools = Pools::default();
    let outcome = tokio::select! {
        outcome = execute(invocation, env, &pools, out) => outcome,
        () = stop => Err(Error::Interrupted),
    };
    pools.shutdown(SHUTDOWN_DRAIN).await;
    outcome
}

async fn execute(
    invocation: Invocation,
    env: &Env,
    pools: &Pools,
    out: &mut impl Write,
) -> Result<(), Error> {
    let configure_roles = invocation.mode == Mode::ConfigureLoginRoles;
    if configure_roles
        && bootstrap::admin_password(env)
            .map_err(Error::ConnString)?
            .is_none()
    {
        return Err(Error::AdminPasswordRequired);
    }
    let (config, options) = connection::migrator(env).map_err(Error::ConnString)?;
    let files = migrations::embedded().map_err(Error::Load)?;
    let pool = Pool::open(&config, &options).await.map_err(Error::Open)?;
    pools.track(&pool);
    let runner = migration_runner::Config {
        mode: invocation.mode,
        statement_timeout: invocation.statement_timeout,
    };
    let outcome = migration_runner::run(&pool, &files, runner, async || {
        bootstrap::configure(env, pools)
            .await
            .map_err(BoxError::from)
    })
    .await
    .map_err(Error::Run)?;
    pool.close();
    if let Err(error) = writeln!(
        out,
        "==> hololive migrations applied (applied={} skipped={} total={})",
        outcome.applied, outcome.skipped, outcome.total
    ) {
        eprintln!("db-migrate: final stdout write failed after successful migration: {error}");
    }
    if configure_roles {
        bootstrap::configure(env, pools)
            .await
            .map_err(Error::Bootstrap)?;
    }
    Ok(())
}

pub fn report(outcome: &Result<(), Error>, stderr: &mut impl Write) -> u8 {
    let written = match outcome {
        Ok(()) => return 0,
        Err(Error::Args(ArgsError::Help)) => write!(stderr, "{USAGE}").map(|()| 0),
        Err(Error::Args(error)) if error.is_usage() => {
            write!(stderr, "{error}\n{USAGE}").map(|()| 2)
        }
        Err(error) => writeln!(stderr, "db-migrate failed: {error}").map(|()| 1),
    };
    written.unwrap_or(1)
}
