use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use hololive_shared::exposition::Sources;
use hololive_shared::health::Health;
use hololive_shared::httpserver::{
    Bound, Extra, Handler, Payload, ReplyFuture, Route, Router, Running, RuntimeRoutes,
};
use hololive_shared::secret::Secret;
use hololive_shared::settings::ServerSettings;
use http::Response;
use http::request::Parts;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use tempfile::TempDir;
use tokio::time::Instant;

use super::{Client, Trust};

pub(super) const KEY: &str = "alarm-key";

#[derive(Clone, Debug)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub key: String,
    pub content_type: String,
    pub body: String,
}

pub type Log = Arc<Mutex<Vec<Seen>>>;
pub type Answer = Pin<Box<dyn Future<Output = (u16, String)> + Send>>;
pub type Responder = Arc<dyn Fn(&Seen) -> Answer + Send + Sync>;

pub struct Fixture {
    pub directory: TempDir,
    pub running: Running,
    pub client: Client,
    pub log: Log,
}

fn write(directory: &TempDir, name: &str, contents: &str) -> PathBuf {
    let path = directory.path().join(name);
    std::fs::File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .expect("create PEM")
        .write_all(contents.as_bytes())
        .expect("write PEM");
    path
}

fn identity(directory: &TempDir) -> (PathBuf, PathBuf, PathBuf) {
    let ca_key = KeyPair::generate().expect("ca key");
    let mut ca = CertificateParams::new(Vec::<String>::new()).expect("ca params");
    ca.distinguished_name.push(DnType::CommonName, "alarm ca");
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let authority = ca.self_signed(&ca_key).expect("ca").pem();
    let issuer = Issuer::new(ca, ca_key);
    let mut leaf = CertificateParams::new(vec!["localhost".to_owned()]).expect("leaf");
    leaf.is_ca = IsCa::ExplicitNoCa;
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let leaf_key = KeyPair::generate().expect("leaf key");
    let certificate = leaf.signed_by(&leaf_key, &issuer).expect("leaf cert");
    (
        write(directory, "ca.crt", &authority),
        write(directory, "server.crt", &certificate.pem()),
        write(directory, "server.key", &leaf_key.serialize_pem()),
    )
}

fn answer(log: Log, seen: Seen, respond: Responder) -> Handler {
    Box::new(move |payload: Payload| -> ReplyFuture {
        let body = match payload {
            Payload::Read(body) => String::from_utf8_lossy(&body).into_owned(),
            Payload::TooLarge | Payload::Failed => String::new(),
        };
        let seen = Seen { body, ..seen };
        let reply = respond(&seen);
        log.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(seen);
        Box::pin(async move {
            let (status, body) = reply.await;
            Response::builder()
                .status(status)
                .header("content-type", "application/json")
                .body(Bytes::from(body))
                .expect("reply")
        })
    })
}

pub fn scripted(replies: &[Script]) -> Responder {
    let table: HashMap<&'static str, (u16, &'static str)> = replies
        .iter()
        .map(|(path, status, body)| (*path, (*status, *body)))
        .collect();
    Arc::new(move |seen: &Seen| -> Answer {
        let reply = table.get(seen.path.as_str()).copied();
        Box::pin(async move {
            reply.map_or((404, String::new()), |(status, body)| {
                (status, body.to_owned())
            })
        })
    })
}

fn routes(log: &Log, respond: Responder) -> Extra {
    let log = Arc::clone(log);
    Arc::new(move |parts: &Parts| -> Option<Route> {
        let header = |name: &str| {
            parts
                .headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_owned()
        };
        let seen = Seen {
            method: parts.method.to_string(),
            path: parts.uri.path().to_owned(),
            key: header("x-api-key"),
            content_type: header("content-type"),
            body: String::new(),
        };
        Some(Route::new(answer(
            Arc::clone(&log),
            seen,
            Arc::clone(&respond),
        )))
    })
}

pub type Script = (&'static str, u16, &'static str);

pub fn fixture(replies: &[Script]) -> Fixture {
    fixture_with(scripted(replies))
}

pub fn fixture_with(respond: Responder) -> Fixture {
    let directory = tempfile::tempdir().expect("tempdir");
    let (ca, cert, key) = identity(&directory);
    let settings = ServerSettings {
        port: 0,
        api_key: Secret::new(KEY),
        http_transports: vec!["h3".to_owned()],
        h3_addr: "127.0.0.1:0".to_owned(),
        h3_cert_file: cert.to_string_lossy().into_owned(),
        h3_key_file: key.to_string_lossy().into_owned(),
        short_link_addr: String::new(),
        metrics_addr: String::new(),
    };
    let log = Log::default();
    let metrics = Sources::default().metrics();
    let router = Router::runtime(
        Arc::new(Health::new("fixture")),
        metrics.clone(),
        RuntimeRoutes {
            api_key: Secret::new(KEY),
            internal: Some(routes(&log, respond)),
            ..RuntimeRoutes::default()
        },
    );
    let bound = Bound::bind(&settings, router, metrics).expect("bind");
    let base = format!("https://127.0.0.1:{}/", bound.h3_addr().port());
    let running = bound.start();
    let trust = Trust {
        ca_cert_file: &ca,
        server_name: "localhost",
    };
    let client = Client::connect(&base, &format!(" {KEY} "), trust).expect("client");
    Fixture {
        directory,
        running,
        client,
        log,
    }
}

impl Fixture {
    pub fn seen(&self) -> Vec<Seen> {
        self.log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub async fn stop(self) {
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        self.running.shutdown(deadline).await.expect("shutdown");
    }
}
