use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use super::{config, fetch};
use crate::providerhttp::ProviderHttpClient;

const REPLY: &[u8] =
    b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\n\r\n{}";

fn read_request(stream: &mut impl Read) {
    let mut seen = Vec::new();
    let mut buffer = [0u8; 1024];
    while !seen.windows(4).any(|window| window == b"\r\n\r\n") {
        let count = stream.read(&mut buffer).expect("read request");
        assert_ne!(count, 0, "client closed before sending a request");
        seen.extend_from_slice(&buffer[..count]);
    }
}

fn serve_once(server: rustls::ServerConfig, listener: TcpListener) -> JoinHandle<Option<Vec<u8>>> {
    thread::spawn(move || {
        let (tcp, _) = listener.accept().expect("accept");
        let connection = rustls::ServerConnection::new(Arc::new(server)).expect("connection");
        let mut stream = rustls::StreamOwned::new(connection, tcp);
        read_request(&mut stream);
        stream.write_all(REPLY).expect("reply");
        stream.flush().expect("flush");
        stream.conn.alpn_protocol().map(<[u8]>::to_vec)
    })
}

fn h2_preferring_server(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> rustls::ServerConfig {
    let mut server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("TLS protocol versions")
    .with_no_client_auth()
    .with_single_cert(vec![cert], key)
    .expect("server tls");
    server.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    server
}

#[tokio::test]
async fn provider_requests_negotiate_http1_against_a_server_preferring_h2() {
    let issued =
        rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).expect("certificate");
    let cert = issued.cert.der().clone();
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(issued.signing_key.serialize_der()));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("https://{}", listener.local_addr().expect("address"));
    let negotiated = serve_once(h2_preferring_server(cert.clone(), key), listener);
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).expect("root");
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("TLS protocol versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
    let client = ProviderHttpClient::with_tls(&config(), tls).expect("client");
    let fetched = fetch(&client, &base).await;
    let negotiated = negotiated.join().expect("server thread");
    assert_eq!(negotiated.as_deref(), Some(&b"http/1.1"[..]));
    assert_eq!(fetched.expect("fetch").as_ref(), b"{}");
}
