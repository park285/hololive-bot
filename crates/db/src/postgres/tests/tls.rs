use std::assert_matches;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::postgres::fixture;
use crate::postgres::{Error, Pool, Querier, Statement, Tls};

const SSL_IN_USE: &str = "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verify_full_encrypts_and_checks_the_server_name() {
    let server = fixture::server();
    let tls = Tls::VerifyFull {
        root_cert: fixture::ca("ca.pem"),
    };
    let pool = Pool::open(
        &server.config_at("localhost", server.port, tls.clone()),
        &fixture::options(),
    )
    .await
    .expect("verified TLS connection");
    let lease = pool.acquire().await.expect("lease");
    let row = lease
        .query_one(&Statement::asset(SSL_IN_USE), &[])
        .await
        .expect("ssl status");
    assert!(row.get::<_, bool>(0));
    let mismatch = Pool::open(
        &server.config_at("127.0.0.1", server.port, tls),
        &fixture::options(),
    )
    .await
    .expect_err("certificate does not name 127.0.0.1");
    assert_matches!(mismatch, Error::Connect(_));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verify_full_rejects_an_unknown_authority() {
    let server = fixture::server();
    let tls = Tls::VerifyFull {
        root_cert: fixture::ca("other-ca.pem"),
    };
    let error = Pool::open(
        &server.config_at("localhost", server.port, tls),
        &fixture::options(),
    )
    .await
    .expect_err("untrusted certificate");
    assert_matches!(error, Error::Connect(_));
    assert!(!error.to_string().contains(&server.password));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verify_full_never_falls_back_to_plaintext() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    let refuse = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut request = [0_u8; 8];
        socket.read_exact(&mut request).await.expect("ssl request");
        socket.write_all(b"N").await.expect("refuse ssl");
        let mut rest = Vec::new();
        socket.read_to_end(&mut rest).await.ok();
        (request, rest)
    });
    let server = fixture::server();
    let tls = Tls::VerifyFull {
        root_cert: fixture::ca("ca.pem"),
    };
    let error = Pool::open(
        &server.config_at("localhost", port, tls),
        &fixture::options(),
    )
    .await
    .expect_err("server without TLS");
    assert_matches!(error, Error::Connect(_));
    let (request, rest) = refuse.await.expect("listener");
    assert_eq!(request, [0, 0, 0, 8, 4, 210, 22, 47]);
    assert_eq!(rest, Vec::<u8>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disable_mode_stays_plaintext() {
    let pool = Pool::open(&fixture::server().config(), &fixture::options())
        .await
        .expect("open pool");
    let lease = pool.acquire().await.expect("lease");
    let row = lease
        .query_one(&Statement::asset(SSL_IN_USE), &[])
        .await
        .expect("ssl status");
    assert!(!row.get::<_, bool>(0));
}
