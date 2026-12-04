use std::str::FromStr;
use std::sync::OnceLock;
use std::time::Duration;

use hololive_shared::postgres::{
    self, CancelPolicy, Config, Endpoint, Options, Password, Pool, PoolOptions, Querier,
    RuntimeParams, Statement, Tls,
};
use tokio::sync::OnceCell;
use tokio_postgres::config::Host;

const URL_ENV: &str = "HOLOLIVE_TEST_POSTGRES_URL";
const FIXTURE_ROLES: Statement = Statement::asset(include_str!("queries/fixture_roles.sql"));

pub struct Server {
    host: String,
    port: u16,
    user: String,
    password: String,
    database: String,
}

pub fn server() -> &'static Server {
    static SERVER: OnceLock<Server> = OnceLock::new();
    SERVER.get_or_init(parse)
}

fn parse() -> Server {
    let url = std::env::var(URL_ENV)
        .unwrap_or_else(|_| panic!("dbtest: {URL_ENV} is required; run scripts/ci/rust-gate.sh"));
    let parsed = tokio_postgres::Config::from_str(&url)
        .unwrap_or_else(|_| panic!("dbtest: {URL_ENV} is not a valid PostgreSQL URL"));
    let Some(Host::Tcp(host)) = parsed.get_hosts().first() else {
        panic!("dbtest: {URL_ENV} must name a TCP host");
    };
    let password = parsed
        .get_password()
        .and_then(|password| String::from_utf8(password.to_vec()).ok())
        .unwrap_or_else(|| panic!("dbtest: {URL_ENV} must carry a UTF-8 password"));
    Server {
        host: host.clone(),
        port: parsed.get_ports().first().copied().unwrap_or(5432),
        user: parsed
            .get_user()
            .unwrap_or_else(|| panic!("dbtest: {URL_ENV} must name a user"))
            .to_owned(),
        password,
        database: parsed.get_dbname().unwrap_or("postgres").to_owned(),
    }
}

impl Server {
    pub fn config(&self, database: &str) -> Config {
        Config {
            endpoint: Endpoint::Tcp {
                host: self.host.clone(),
                port: self.port,
            },
            user: self.user.clone(),
            password: Some(Password::new(self.password.clone())),
            database: database.to_owned(),
            tls: Tls::Disable,
        }
    }
}

pub fn options(max_conns: usize) -> Options {
    Options {
        pool: PoolOptions {
            min_conns: 0,
            max_conns,
            max_lifetime: Duration::from_hours(1),
            lifetime_jitter: Duration::ZERO,
            max_idle: Duration::from_mins(30),
            health_check_period: Duration::from_mins(1),
            acquire_ping_timeout: Duration::from_secs(1),
        },
        startup_ping_timeout: Duration::from_secs(5),
        runtime_params: RuntimeParams::default(),
        cancel: Some(CancelPolicy {
            cancel_delay: Duration::ZERO,
            deadline_delay: Duration::from_secs(1),
        }),
        acquire: None,
    }
}

pub async fn admin() -> Result<Pool, postgres::Error> {
    let server = server();
    Pool::open(&server.config(&server.database), &options(1)).await
}

pub async fn provision_roles() {
    static ROLES: OnceCell<()> = OnceCell::const_new();
    ROLES
        .get_or_try_init(|| async {
            let admin = admin().await?;
            let lease = admin.acquire().await?;
            lease.batch_execute(FIXTURE_ROLES.sql()).await
        })
        .await
        .unwrap_or_else(|error| panic!("dbtest: provision cluster fixture roles: {error}"));
}
