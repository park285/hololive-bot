use std::error::Error;
use std::future;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use bytes::Bytes;
use hololive_shared::postgres::{Config, Endpoint, Options, Pool, PoolOptions, RuntimeParams, Tls};
use hololive_shared::secret::Secret;
use http::header::LOCATION;
use http::{Method, Request, Response, StatusCode};
use http_body_util::{Empty, Full};

type Failure = Box<dyn Error + Send + Sync>;

const CA_FILE: &str = "/fixture/ca.pem";
const CERT_FILE: &str = "/fixture/cert.pem";
const KEY_FILE: &str = "/fixture/key.pem";
const IRIS: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 3443);
const DEADLINE: Duration = Duration::from_mins(1);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const ROUTES: [(&str, u16); 3] = [
    ("/api/holo/", 30006),
    ("/l/", 30001),
    ("/internal/alarm/", 30007),
];

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: &[String]) -> Result<(), Failure> {
    match args {
        [command] if command == "migrate" => tokio::time::timeout(DEADLINE, migrate()).await?,
        [command] if command == "iris" => serve_iris().await,
        [method, path, expected, body] => {
            tokio::time::timeout(DEADLINE, request(method, path, expected, body)).await?
        }
        _ => Err("expected migrate, iris or METHOD PATH STATUS BODY".into()),
    }
}

async fn migrate() -> Result<(), Failure> {
    let config = Config {
        endpoint: Endpoint::Tcp {
            host: Ipv4Addr::LOCALHOST.to_string(),
            port: 5432,
        },
        user: "dbtest".to_owned(),
        password: Some(Secret::new(std::env::var("PGPASSWORD")?)),
        database: "dbtest".to_owned(),
        tls: Tls::Disable,
    };
    let pool = Pool::open(&config, &pool_options()).await?;
    let applied = hololive_dbtest::apply_migrations(&pool).await;
    pool.close();
    Ok(applied?)
}

fn pool_options() -> Options {
    Options {
        pool: PoolOptions {
            min_conns: 0,
            max_conns: 1,
            max_lifetime: Duration::from_hours(1),
            lifetime_jitter: Duration::ZERO,
            max_idle: Duration::from_mins(1),
            health_check_period: Duration::from_mins(1),
            acquire_ping_timeout: Duration::from_secs(1),
        },
        startup_ping_timeout: Duration::from_secs(30),
        runtime_params: RuntimeParams::default(),
        cancel: None,
        acquire: None,
        after_connect: None,
    }
}

async fn serve_iris() -> Result<(), Failure> {
    let server = iris_h3::Server::bind(&iris_h3::ServerOptions {
        address: IRIS,
        cert_file: CERT_FILE.into(),
        key_file: KEY_FILE.into(),
        reload_interval: Duration::from_hours(1),
        header_read_timeout: Duration::from_secs(10),
        body_read_timeout: Some(Duration::from_secs(10)),
        max_connections: None,
    })?;
    server
        .serve(|request| async move { ready(&request) }, future::pending())
        .await;
    Ok(())
}

fn ready(request: &Request<iris_h3::RequestBody>) -> Response<Empty<Bytes>> {
    let status = if request.method() == Method::GET && request.uri().path() == "/ready" {
        let _ = writeln!(io::stderr(), "GET /ready");
        StatusCode::OK
    } else {
        let _ = writeln!(io::stderr(), "rejected unexpected fixture request");
        StatusCode::NOT_FOUND
    };
    let mut response = Response::new(Empty::new());
    *response.status_mut() = status;
    response
}

async fn request(method: &str, path: &str, expected: &str, body: &str) -> Result<(), Failure> {
    let port = ROUTES
        .into_iter()
        .find_map(|(prefix, port)| path.starts_with(prefix).then_some(port))
        .ok_or("path outside verification routes")?;
    let anchors = iris_h3::load_trust_anchors(Path::new(CA_FILE))?;
    let config = iris_h3::client_config(&anchors, iris_h3::QuicSettings::STACK)?;
    let client = iris_h3::Client::new(
        config,
        iris_h3::ClientOptions {
            host: Ipv4Addr::LOCALHOST.to_string(),
            port,
            server_name: None,
            guard: None,
            handshake_timeout: Some(REQUEST_TIMEOUT),
        },
    );
    let call = Call {
        method,
        path,
        port,
        body,
    };
    let outcome = tokio::time::timeout(REQUEST_TIMEOUT, call.exchange(&client)).await;
    client.close().await;
    let status = outcome??;
    if status.as_str() == expected {
        Ok(())
    } else {
        Err(format!("expected {expected}, received {status}").into())
    }
}

struct Call<'a> {
    method: &'a str,
    path: &'a str,
    port: u16,
    body: &'a str,
}

impl Call<'_> {
    async fn exchange(&self, client: &iris_h3::Client) -> Result<StatusCode, Failure> {
        let request = Request::builder()
            .method(Method::from_bytes(self.method.as_bytes())?)
            .uri(format!("https://127.0.0.1:{}{}", self.port, self.path))
            .header("content-type", "application/json")
            .header("x-api-key", std::env::var("C3_KEY").unwrap_or_default())
            .body(Full::new(Bytes::copy_from_slice(self.body.as_bytes())))?;
        let mut response = client.send(request).await?;
        let mut received = Vec::new();
        while let Some(chunk) = response.body.next().await? {
            received.extend_from_slice(&chunk);
        }
        io::stdout().write_all(&received)?;
        let status = response.head.status;
        let mut stderr = io::stderr();
        writeln!(
            stderr,
            "{} {}",
            status.as_u16(),
            status.canonical_reason().unwrap_or_default()
        )?;
        if let Some(location) = response.head.headers.get(LOCATION) {
            writeln!(stderr, "Location: {:?}", location.to_str()?)?;
        }
        Ok(status)
    }
}
