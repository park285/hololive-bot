use std::convert::Infallible;
use std::sync::Arc;

use bytes::Bytes;
use hololive_holodex::Provider;
use hololive_shared::secret::Secret;
use http::{Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use rcgen::{BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const HOLOLIVE: &str = r#"[{"id":"live-1","title":"Live stream","status":"live","channel_id":"channel-live","channel":{"id":"channel-live","name":"Live Member","org":"Hololive"}}]"#;

#[derive(Clone, Copy)]
pub enum Upstream {
    HololiveOnly,
    NothingFound,
}

impl Upstream {
    fn answer(self, query: &str) -> Response<Full<Bytes>> {
        let hololive = query.split('&').any(|pair| pair == "org=Hololive");
        let (status, body) = match (self, hololive) {
            (Self::HololiveOnly, true) => (StatusCode::OK, HOLOLIVE),
            _ => (StatusCode::NOT_FOUND, "not found\n"),
        };
        let mut response = Response::new(Full::new(Bytes::from_static(body.as_bytes())));
        *response.status_mut() = status;
        response
    }
}

struct Identity {
    roots: rustls::RootCertStore,
    server: rustls::ServerConfig,
}

fn identity() -> Identity {
    let ca_key = KeyPair::generate().expect("ca key");
    let mut ca = CertificateParams::new(Vec::<String>::new()).expect("ca params");
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let authority = ca.self_signed(&ca_key).expect("ca");
    let issuer = Issuer::new(ca, ca_key);
    let mut leaf = CertificateParams::new(vec!["localhost".to_owned()]).expect("leaf");
    leaf.is_ca = IsCa::ExplicitNoCa;
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let leaf_key = KeyPair::generate().expect("leaf key");
    let certificate = leaf.signed_by(&leaf_key, &issuer).expect("leaf cert");
    let mut roots = rustls::RootCertStore::empty();
    roots.add(authority.der().clone()).expect("trust ca");
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));
    let mut server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("TLS protocol versions")
    .with_no_client_auth()
    .with_single_cert(vec![certificate.der().clone()], key)
    .expect("server tls");
    server.alpn_protocols = vec![b"h2".to_vec()];
    Identity { roots, server }
}

async fn serve(listener: TcpListener, acceptor: TlsAcceptor, upstream: Upstream) {
    while let Ok((stream, _)) = listener.accept().await {
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            let Ok(stream) = acceptor.accept(stream).await else {
                return;
            };
            let service = service_fn(move |request: Request<Incoming>| async move {
                let query = request.uri().query().unwrap_or_default().to_owned();
                Ok::<_, Infallible>(upstream.answer(&query))
            });
            hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                .serve_connection(TokioIo::new(stream), service)
                .await
                .ok();
        });
    }
}

pub async fn provider(upstream: Upstream) -> Arc<Provider> {
    let Identity { roots, server } = identity();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    tokio::spawn(serve(
        listener,
        TlsAcceptor::from(Arc::new(server)),
        upstream,
    ));
    let defaults = hololive_holodex::Config::default();
    let config = hololive_holodex::Config {
        base_url: format!("https://localhost:{port}/api/v2"),
        distributed: hololive_holodex::DistributedRateLimit {
            enabled: false,
            ..defaults.distributed.clone()
        },
        ..defaults
    };
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("TLS protocol versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
    let client = hololive_holodex::Client::new(config, &Secret::new("test-key"), tls, None)
        .expect("holodex");
    Arc::new(Provider::new(Arc::new(client), 2))
}
