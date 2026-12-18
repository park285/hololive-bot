use std::net::SocketAddr;
use std::time::{Duration, Instant};

use hololive_shared::secret::Secret;
use rustix::net::sockopt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UnixListener};
use tokio::time::timeout;

use crate::postgres::config::{TCP_KEEPALIVE_IDLE, TCP_KEEPALIVE_INTERVAL, TCP_KEEPALIVE_RETRIES};
use crate::postgres::direct::dial_any;
use crate::postgres::fixture;
use crate::postgres::{Config, Direct, Endpoint, Error, RuntimeParams, Tls};

const TIMEOUT: Duration = Duration::from_secs(5);

fn params() -> RuntimeParams {
    RuntimeParams::default()
        .set("application_name", "hololive-direct-test")
        .expect("params")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_connection_binds_scram_to_the_verified_tls_channel() {
    let server = fixture::server();
    let tls = Tls::VerifyFull {
        root_cert: fixture::ca("ca.pem"),
    };
    let mut direct = Direct::connect(
        &server.config_at("localhost", server.port, tls),
        &params(),
        TIMEOUT,
    )
    .await
    .expect("channel-bound connection");
    let row = direct
        .client()
        .query_one(
            "SELECT ssl, current_setting('application_name') FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
            &[],
        )
        .await
        .expect("session");
    assert_eq!(
        (row.get::<_, bool>(0), row.get::<_, String>(1)),
        (true, "hololive-direct-test".to_owned())
    );
    direct.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_connection_refuses_authentication_without_channel_binding() {
    let server = fixture::server();
    let Err(error) = Direct::connect(&server.config(), &params(), TIMEOUT).await else {
        panic!("plaintext authentication was accepted");
    };
    assert!(matches!(error, Error::Connect(_)), "{error}");
    assert!(error.to_string().contains("channel binding"), "{error}");
    assert!(!error.to_string().contains(&server.password));
}

async fn refused_address() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind")
        .local_addr()
        .expect("address")
}

#[tokio::test]
async fn dialing_skips_refused_addresses_and_keeps_the_first_reachable_one() {
    let refused = refused_address().await;
    let first = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let second = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let target = first.local_addr().expect("address");
    let stream = dial_any([refused, target, second.local_addr().expect("address")])
        .await
        .expect("reachable address");
    assert_eq!(stream.peer_addr().expect("peer"), target);
}

#[tokio::test]
async fn dialing_reports_the_refusal_when_no_address_answers() {
    let refused = refused_address().await;
    assert!(matches!(dial_any([refused]).await, Err(Error::Dial(_))));
    assert!(matches!(
        dial_any(std::iter::empty()).await,
        Err(Error::Resolve(_))
    ));
}

fn local_config(endpoint: Endpoint) -> Config {
    Config {
        endpoint,
        user: "hololive".to_owned(),
        password: Some(Secret::new("secret")),
        database: "hololive".to_owned(),
        tls: Tls::Disable,
    }
}

#[tokio::test]
async fn a_handshake_that_never_answers_ends_at_the_connect_bound() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    let accepted = tokio::spawn(async move { listener.accept().await.map(|(stream, _)| stream) });
    let config = local_config(Endpoint::Tcp {
        host: "127.0.0.1".to_owned(),
        port,
    });
    let started = Instant::now();
    let outcome = timeout(
        TIMEOUT,
        Direct::connect(&config, &params(), Duration::from_millis(200)),
    )
    .await
    .expect("connect gives up before the outer bound");
    let Err(error) = outcome else {
        panic!("a silent server completed a handshake");
    };
    assert!(matches!(error, Error::ConnectTimeout), "{error}");
    assert!(started.elapsed() < Duration::from_secs(2));
    drop(accepted);
}

#[tokio::test]
async fn dialed_streams_probe_an_idle_peer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let stream = dial_any([listener.local_addr().expect("address")])
        .await
        .expect("reachable address");
    assert!(sockopt::socket_keepalive(&stream).expect("keepalive is readable"));
    assert_eq!(
        (
            sockopt::tcp_keepidle(&stream).expect("idle is readable"),
            sockopt::tcp_keepintvl(&stream).expect("interval is readable"),
            sockopt::tcp_keepcnt(&stream).expect("count is readable"),
        ),
        (
            TCP_KEEPALIVE_IDLE,
            TCP_KEEPALIVE_INTERVAL,
            TCP_KEEPALIVE_RETRIES
        )
    );
}

async fn answer_without_authentication(listener: UnixListener) -> std::io::Result<()> {
    let (mut stream, _) = listener.accept().await?;
    let length = stream.read_u32().await?;
    let mut startup = vec![0; usize::try_from(length).expect("length fits") - 4];
    stream.read_exact(&mut startup).await?;
    stream
        .write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 0, b'Z', 0, 0, 0, 5, b'I'])
        .await?;
    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).await.map(drop)
}

#[tokio::test]
async fn a_socket_session_does_not_demand_channel_binding() {
    let dir = tempfile::tempdir().expect("tempdir");
    let port = 5432;
    let listener =
        UnixListener::bind(dir.path().join(format!(".s.PGSQL.{port}"))).expect("socket binds");
    let server = tokio::spawn(answer_without_authentication(listener));
    let config = local_config(Endpoint::Socket {
        directory: dir.path().to_path_buf(),
        port,
    });
    let direct = Direct::connect(&config, &params(), TIMEOUT)
        .await
        .expect("socket session opens");
    direct.close().await;
    server
        .await
        .expect("server task completes")
        .expect("server exchange completes");
}
