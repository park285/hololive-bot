use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, StatusCode};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};

pub struct Identity {
    pub authority: String,
    pub cert_file: String,
    pub key_file: String,
}

pub fn identity(dir: &Path) -> Identity {
    let ca_key = KeyPair::generate().expect("ca key");
    let mut ca = CertificateParams::new(Vec::<String>::new()).expect("ca params");
    ca.distinguished_name
        .push(DnType::CommonName, "alarm worker test ca");
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let authority = ca.self_signed(&ca_key).expect("ca certificate").pem();
    let issuer = Issuer::new(ca, ca_key);
    let mut leaf = CertificateParams::new(vec!["localhost".to_owned()]).expect("leaf params");
    leaf.is_ca = IsCa::ExplicitNoCa;
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let leaf_key = KeyPair::generate().expect("leaf key");
    let certificate = leaf
        .signed_by(&leaf_key, &issuer)
        .expect("leaf certificate");
    Identity {
        authority,
        cert_file: write(dir, "server.crt", &certificate.pem()),
        key_file: write(dir, "server.key", &leaf_key.serialize_pem()),
    }
}

fn write(dir: &Path, name: &str, contents: &str) -> String {
    let path = dir.join(name);
    std::fs::File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .expect("create PEM")
        .write_all(contents.as_bytes())
        .expect("write PEM");
    path.to_string_lossy().into_owned()
}

pub fn client(identity: &Identity, bound: SocketAddr) -> iris_h3::Client {
    let roots = iris_h3::parse_trust_anchors(identity.authority.as_bytes()).expect("roots");
    let config =
        iris_h3::client_config(&roots, iris_h3::QuicSettings::STACK).expect("client config");
    iris_h3::Client::new(
        config,
        iris_h3::ClientOptions {
            host: Ipv4Addr::LOCALHOST.to_string(),
            port: bound.port(),
            server_name: Some("localhost".to_owned()),
            guard: None,
            handshake_timeout: Some(Duration::from_secs(5)),
        },
    )
}

pub struct Call<'a> {
    pub method: Method,
    pub path: &'a str,
    pub key: Option<&'a str>,
    pub body: Option<&'a str>,
}

pub async fn call(client: &iris_h3::Client, call: Call<'_>) -> (StatusCode, String) {
    let mut request = Request::builder()
        .method(call.method)
        .uri(format!("https://localhost{}", call.path));
    if let Some(key) = call.key {
        request = request.header("x-api-key", key);
    }
    if call.body.is_some() {
        request = request.header("content-type", "application/json");
    }
    let body = call
        .body
        .map_or_default(|body| Bytes::from(body.to_owned()));
    let request = request
        .body(http_body_util::Full::new(body))
        .expect("request");
    let mut response = client.send(request).await.expect("send");
    let mut text = Vec::new();
    while let Some(chunk) = response.body.next().await.expect("body") {
        text.extend_from_slice(&chunk);
    }
    (
        response.head.status,
        String::from_utf8(text).expect("utf-8 body"),
    )
}
