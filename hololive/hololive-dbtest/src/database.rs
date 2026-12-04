use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_shared::postgres::{self, Config, Lease, Password, Pool, Querier};

use crate::migrations::{Error, apply_migrations, db};
use crate::{server, template};

const TEST_CONNS: usize = 4;
const DROP_TIMEOUT: Duration = Duration::from_secs(30);

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub struct TestDatabase {
    pool: Pool,
    name: String,
}

impl fmt::Debug for TestDatabase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestDatabase")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl TestDatabase {
    pub async fn new() -> Self {
        let template = template::template().await;
        Self::create(Some(&template)).await
    }

    pub async fn blank() -> Self {
        Self::create(None).await
    }

    pub async fn replay() -> Self {
        let database = Self::blank().await;
        apply_migrations(&database.pool)
            .await
            .unwrap_or_else(|error| panic!("dbtest: apply migrations: {error}"));
        database
    }

    pub const fn pool(&self) -> &Pool {
        &self.pool
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub async fn open_pool(&self) -> Pool {
        Pool::open(
            &server::server().config(&self.name),
            &server::options(TEST_CONNS),
        )
        .await
        .unwrap_or_else(|error| panic!("dbtest: connect {}: {error}", self.name))
    }

    pub fn config(&self) -> Config {
        server::server().config(&self.name)
    }

    pub async fn open_pool_as(&self, user: &str, password: &str) -> Result<Pool, postgres::Error> {
        let mut config = self.config();
        config.user = user.to_owned();
        config.password = Some(Password::new(password));
        Pool::open(&config, &server::options(1)).await
    }

    async fn create(template: Option<&str>) -> Self {
        server::provision_roles().await;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let name = format!(
            "test_{nanos}_{}",
            SEQUENCE.fetch_add(1, Ordering::Relaxed) + 1
        );
        create_database(&name, template)
            .await
            .unwrap_or_else(|error| panic!("dbtest: create database {name}: {error}"));
        match Pool::open(
            &server::server().config(&name),
            &server::options(TEST_CONNS),
        )
        .await
        {
            Ok(pool) => Self { pool, name },
            Err(error) => {
                let cleanup = drop_named(&name).await;
                panic!("dbtest: connect test database pool: {error}; cleanup: {cleanup:?}")
            }
        }
    }
}

impl Drop for TestDatabase {
    fn drop(&mut self) {
        self.pool.close();
        let name = std::mem::take(&mut self.name);
        let outcome = std::thread::spawn(move || drop_blocking(&name)).join();
        if std::thread::panicking() {
            return;
        }
        match outcome {
            Ok(Ok(())) => {}
            Ok(Err(error)) => panic!("dbtest: drop database: {error}"),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }
}

fn drop_blocking(name: &str) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("{name}: start runtime: {error}"))?;
    runtime.block_on(async {
        match tokio::time::timeout(DROP_TIMEOUT, drop_named(name)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(format!("{name}: {error}")),
            Err(_) => Err(format!("{name}: timed out after {DROP_TIMEOUT:?}")),
        }
    })
}

async fn create_database(name: &str, template: Option<&str>) -> Result<(), Error> {
    let admin = server::admin()
        .await
        .map_err(db("connect base for database setup"))?;
    let lease = admin
        .acquire()
        .await
        .map_err(db("acquire base connection"))?;
    let statement = match template {
        Some(template) => format!(
            "CREATE DATABASE {} TEMPLATE {}",
            quote_ident(name),
            quote_ident(template)
        ),
        None => format!("CREATE DATABASE {}", quote_ident(name)),
    };
    lease
        .batch_execute(&statement)
        .await
        .map_err(db("create database"))
}

pub async fn drop_named(name: &str) -> Result<(), Error> {
    let admin = server::admin().await.map_err(db("connect base for drop"))?;
    let lease = admin
        .acquire()
        .await
        .map_err(db("acquire base connection"))?;
    drop_database(&lease, name).await
}

pub async fn drop_database(lease: &Lease, name: &str) -> Result<(), Error> {
    lease
        .batch_execute(&format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            quote_ident(name)
        ))
        .await
        .map_err(db("drop database with force"))
}

pub fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}
