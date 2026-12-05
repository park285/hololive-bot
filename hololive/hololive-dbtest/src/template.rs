use std::time::{Duration, Instant};

use hololive_shared::migration::{File, LockConfig, sha256_hex, with_advisory_lock};
use hololive_shared::postgres::{Lease, Pool, Querier, Quoted, Statement};
use tokio::sync::OnceCell;

use crate::database::drop_database;
use crate::migrations::{Error, db, install, migrations_dir, read_migrations};
use crate::server;

const TEMPLATE_MARKER: Statement = Statement::asset(include_str!("queries/template_marker.sql"));
const TEMPLATE_LOCK_KEY: Statement =
    Statement::asset(include_str!("queries/template_lock_key.sql"));
const DATABASE_SESSIONS: Statement =
    Statement::asset(include_str!("queries/database_sessions.sql"));
const RUNTIME_DEFAULT_PRIVILEGES: &str = include_str!("queries/runtime_default_privileges.sql");
const LOCK_WAIT: Duration = Duration::from_mins(5);
const DISCONNECT_WAIT: Duration = Duration::from_secs(10);

pub async fn template() -> String {
    static TEMPLATE: OnceCell<String> = OnceCell::const_new();
    TEMPLATE
        .get_or_try_init(build)
        .await
        .cloned()
        .unwrap_or_else(|error| panic!("dbtest: prepare migration template: {error}"))
}

pub fn fingerprint(files: &[File]) -> String {
    sha256_hex(
        std::iter::once(RUNTIME_DEFAULT_PRIVILEGES.as_bytes()).chain(files.iter().flat_map(
            |file| {
                [
                    file.checksum.as_bytes(),
                    file.name.as_bytes(),
                    b"\0".as_slice(),
                    file.contract.as_bytes(),
                    b"\0".as_slice(),
                ]
            },
        )),
    )
}

async fn build() -> Result<String, Error> {
    server::provision_roles().await;
    let files = read_migrations(&migrations_dir())?;
    let fingerprint = fingerprint(&files);
    let name = format!("dbtest_role_template_{}", &fingerprint[..16]);
    let admin = server::admin()
        .await
        .map_err(db("connect template admin"))?;
    let mut lease = admin
        .acquire()
        .await
        .map_err(db("acquire template lock connection"))?;
    let key: i64 = lease
        .query_one(&TEMPLATE_LOCK_KEY, &[&name])
        .await
        .map_err(db("hash migration template lock key"))?
        .get(0);
    let config = LockConfig {
        acquire: LOCK_WAIT,
        ..LockConfig::new(key)
    };
    with_advisory_lock(&mut lease, config, async |lease| {
        build_locked(lease, &name, &fingerprint, &files).await
    })
    .await
    .map_err(|error| Error::Lock(error.to_string()))?;
    Ok(name)
}

async fn build_locked(
    lease: &Lease,
    name: &str,
    fingerprint: &str,
    files: &[File],
) -> Result<(), Error> {
    let marker = format!("dbtest-template:{fingerprint}");
    let current: Option<String> = lease
        .query_opt(&TEMPLATE_MARKER, &[&name])
        .await
        .map_err(db("inspect migration template"))?
        .and_then(|row| row.get(0));
    if current.as_deref() != Some(marker.as_str()) {
        rebuild(lease, name, &marker, files).await?;
    }
    close_connections(lease, name).await
}

async fn rebuild(lease: &Lease, name: &str, marker: &str, files: &[File]) -> Result<(), Error> {
    drop_database(lease, name).await?;
    lease
        .batch_execute(&format!("CREATE DATABASE {}", Quoted::identifier(name)))
        .await
        .map_err(db("create migration template"))?;
    if let Err(error) = migrate_template(lease, name, files).await {
        return Err(match drop_database(lease, name).await {
            Ok(()) => error,
            Err(cleanup) => Error::Cleanup {
                error: Box::new(error),
                cleanup: Box::new(cleanup),
            },
        });
    }
    lease
        .batch_execute(&format!(
            "COMMENT ON DATABASE {} IS '{marker}'",
            Quoted::identifier(name)
        ))
        .await
        .map_err(db("mark migration template complete"))
}

async fn close_connections(lease: &Lease, name: &str) -> Result<(), Error> {
    lease
        .batch_execute(&format!(
            "ALTER DATABASE {} WITH ALLOW_CONNECTIONS false",
            Quoted::identifier(name)
        ))
        .await
        .map_err(db("close migration template to connections"))
}

async fn migrate_template(lease: &Lease, name: &str, files: &[File]) -> Result<(), Error> {
    let pool = Pool::open(&server::server().config(name), &server::options(1))
        .await
        .map_err(db("connect migration template"))?;
    let applied = grant_runtime_defaults(&pool).await;
    let applied = match applied {
        Ok(()) => install(&pool, files).await,
        Err(error) => Err(error),
    };
    pool.close();
    drop(pool);
    applied?;
    wait_disconnected(lease, name).await
}

async fn grant_runtime_defaults(pool: &Pool) -> Result<(), Error> {
    pool.acquire()
        .await
        .map_err(db("acquire migration template"))?
        .batch_execute(RUNTIME_DEFAULT_PRIVILEGES)
        .await
        .map_err(db("grant runtime default privileges"))
}

async fn wait_disconnected(lease: &Lease, name: &str) -> Result<(), Error> {
    let deadline = Instant::now() + DISCONNECT_WAIT;
    loop {
        let sessions: i64 = lease
            .query_one(&DATABASE_SESSIONS, &[&name])
            .await
            .map_err(db("inspect migration template sessions"))?
            .get(0);
        if sessions == 0 {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::TemplateBusy(name.to_owned()));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
