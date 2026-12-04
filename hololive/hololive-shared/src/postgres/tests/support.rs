use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_postgres::config::Host;

use crate::postgres::{
    CancelPolicy, Config, Endpoint, Options, Password, Pool, PoolMetric, PoolOptions,
    RuntimeParams, Tls,
};

pub struct Server {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: String,
}

pub fn server() -> Server {
    let url = std::env::var("HOLOLIVE_TEST_POSTGRES_URL")
        .expect("HOLOLIVE_TEST_POSTGRES_URL is required; run scripts/ci/rust-gate.sh");
    let parsed = tokio_postgres::Config::from_str(&url).expect("valid test database url");
    let Some(Host::Tcp(host)) = parsed.get_hosts().first() else {
        panic!("test database url must name a TCP host");
    };
    Server {
        host: host.clone(),
        port: parsed.get_ports().first().copied().unwrap_or(5432),
        user: parsed.get_user().expect("test database user").to_owned(),
        password: String::from_utf8(
            parsed
                .get_password()
                .expect("test database password")
                .to_vec(),
        )
        .expect("utf-8 test password"),
        database: parsed.get_dbname().unwrap_or("postgres").to_owned(),
    }
}

pub fn socket_dir() -> PathBuf {
    PathBuf::from(
        std::env::var("HOLOLIVE_TEST_POSTGRES_SOCKET_DIR")
            .expect("HOLOLIVE_TEST_POSTGRES_SOCKET_DIR is required; run scripts/ci/rust-gate.sh"),
    )
}

pub fn ca(name: &str) -> PathBuf {
    let ca = std::env::var("HOLOLIVE_TEST_POSTGRES_CA")
        .expect("HOLOLIVE_TEST_POSTGRES_CA is required; run scripts/ci/rust-gate.sh");
    PathBuf::from(ca).with_file_name(name)
}

impl Server {
    pub fn config(&self) -> Config {
        self.config_at(&self.host, self.port, Tls::Disable)
    }

    pub fn config_at(&self, host: &str, port: u16, tls: Tls) -> Config {
        Config {
            endpoint: Endpoint::Tcp {
                host: host.to_owned(),
                port,
            },
            user: self.user.clone(),
            password: Some(Password::new(self.password.clone())),
            database: self.database.clone(),
            tls,
        }
    }
}

pub fn options() -> Options {
    Options {
        pool: PoolOptions {
            min_conns: 0,
            max_conns: 4,
            max_lifetime: Duration::from_hours(1),
            lifetime_jitter: Duration::ZERO,
            max_idle: Duration::from_mins(30),
            health_check_period: Duration::from_mins(1),
            acquire_ping_timeout: Duration::from_secs(1),
        },
        startup_ping_timeout: Duration::from_secs(5),
        runtime_params: RuntimeParams::default()
            .set("statement_timeout", "30000")
            .and_then(|params| params.set("application_name", "hololive-rusttest"))
            .expect("valid runtime params"),
        cancel: Some(CancelPolicy {
            cancel_delay: Duration::ZERO,
            deadline_delay: Duration::from_secs(1),
        }),
        acquire: None,
    }
}

pub fn metric(pool: &Pool, suffix: &str, state: Option<&str>) -> f64 {
    let mut found = None;
    pool.visit_metrics(|metric: PoolMetric| {
        if metric.suffix == suffix && metric.state == state {
            found = Some(metric.value);
        }
    });
    found.expect("metric exists")
}

#[derive(Default)]
struct Registry(Mutex<Vec<Arc<AtomicBool>>>);

#[derive(Clone, Default)]
pub struct Proxy {
    frozen: Arc<Registry>,
    swallow: Arc<AtomicBool>,
}

impl Proxy {
    pub async fn start(target: (String, u16)) -> (Self, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
        let port = listener.local_addr().expect("proxy address").port();
        let proxy = Self::default();
        let routes = proxy.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                routes.route(client, target.clone());
            }
        });
        (proxy, port)
    }

    fn route(&self, client: TcpStream, target: (String, u16)) {
        if self.swallow.load(Ordering::Acquire) {
            tokio::spawn(discard(client));
            return;
        }
        let flag = Arc::new(AtomicBool::new(false));
        self.frozen
            .0
            .lock()
            .expect("proxy registry")
            .push(Arc::clone(&flag));
        tokio::spawn(relay(client, target, flag));
    }

    pub fn swallow_new(&self) {
        self.swallow.store(true, Ordering::Release);
    }

    pub fn freeze_existing(&self) {
        for flag in self.frozen.0.lock().expect("proxy registry").iter() {
            flag.store(true, Ordering::Release);
        }
    }
}

async fn discard(mut client: TcpStream) {
    let mut buffer = [0_u8; 512];
    while matches!(client.read(&mut buffer).await, Ok(read) if read > 0) {}
}

async fn relay(client: TcpStream, target: (String, u16), frozen: Arc<AtomicBool>) {
    let Ok(server) = TcpStream::connect(target).await else {
        return;
    };
    let (client_read, client_write) = client.into_split();
    let (server_read, server_write) = server.into_split();
    tokio::spawn(pump(client_read, server_write, Arc::clone(&frozen)));
    pump(server_read, client_write, frozen).await;
}

async fn pump(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    frozen: Arc<AtomicBool>,
) {
    let mut buffer = vec![0_u8; 16 * 1024];
    while let Ok(read) = from.read(&mut buffer).await {
        if read == 0 {
            return;
        }
        if frozen.load(Ordering::Acquire) {
            continue;
        }
        if to.write_all(&buffer[..read]).await.is_err() {
            return;
        }
    }
}
