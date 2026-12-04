use std::time::Duration;

use super::support;
use crate::postgres::{Direct, Error, RuntimeParams, Tls};

const TIMEOUT: Duration = Duration::from_secs(5);

fn params() -> RuntimeParams {
    RuntimeParams::default()
        .set("application_name", "hololive-direct-test")
        .expect("params")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_connection_binds_scram_to_the_verified_tls_channel() {
    let server = support::server();
    let tls = Tls::VerifyFull {
        root_cert: support::ca("ca.pem"),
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
    let server = support::server();
    let Err(error) = Direct::connect(&server.config(), &params(), TIMEOUT).await else {
        panic!("plaintext authentication was accepted");
    };
    assert!(matches!(error, Error::Connect(_)), "{error}");
    assert!(error.to_string().contains("channel binding"), "{error}");
    assert!(!error.to_string().contains(&server.password));
}
