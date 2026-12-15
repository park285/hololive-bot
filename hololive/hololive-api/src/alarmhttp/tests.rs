use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use hololive_shared::contracts::alarm::subscription::{
    ENTRY_PAGE_PATH, EntryCursor, EntryPageRequest, Subscribe, Unsubscribe,
};
use hololive_shared::contracts::alarm::{EventGradeRequest, EventGradeResponse, GradeRegion};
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

use super::{Advance, Client, Error, Trust};

const KEY: &str = "alarm-key";

fn later() -> std::time::Instant {
    std::time::Instant::now() + std::time::Duration::from_secs(10)
}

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

const SCRIPTS: [Script; 5] = [
    (
        "/internal/alarm/remove",
        200,
        r#"{"success":true,"data":{"removed":true}}"#,
    ),
    (
        "/internal/alarm/keys",
        200,
        r#"{"success":true,"data":[{"room_id":"1","room_name":"r","channel_id":"UC","member_name":"m"}]}"#,
    ),
    (
        "/internal/alarm/count",
        200,
        r#"{"success":true,"data":{"count":7}}"#,
    ),
    (
        "/internal/alarm/add",
        200,
        r#"{"success":false,"error":"invalid_request","message":"  "}"#,
    ),
    (
        "/internal/alarm/room-name",
        503,
        r#"{"success":false,"error":"alarm_store_unavailable"}"#,
    ),
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inconsistent_subscription_pages_do_not_advance_or_restart_a_cursor() {
    let request = EntryPageRequest {
        limit: 1,
        after: Some(EntryCursor {
            room_id: "r1".to_owned(),
            channel_id: "UC".to_owned(),
        }),
    };
    for data in [
        r#"{"success":true,"data":{"entries":[],"next":{"room_id":"r1","channel_id":"UC"}}}"#,
        r#"{"success":true,"data":{"entries":[{"room_id":"r1","channel_id":"UC","room_name":"r","member_name":"m"}],"next":null}}"#,
        r#"{"success":true,"data":{"entries":[{"room_id":"r2","channel_id":"UC","room_name":"r","member_name":"m"}],"next":{"room_id":"r3","channel_id":"UC"}}}"#,
        r#"{"success":true,"data":{"entries":[{"room_id":"r2","channel_id":"UC","room_name":"r","member_name":"m"},{"room_id":"r3","channel_id":"UC","room_name":"s","member_name":"n"}],"next":null}}"#,
    ] {
        let fx = fixture(&[(ENTRY_PAGE_PATH, 200, data)]);
        assert!(matches!(
            fx.client.entry_page(&request).await,
            Err(Error::InvalidEntryPage)
        ));
        fx.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_omitted_cursor_is_not_the_end_of_the_subscription_list() {
    let request = EntryPageRequest {
        limit: 1,
        after: None,
    };
    let fx = fixture(&[(
        ENTRY_PAGE_PATH,
        200,
        r#"{"success":true,"data":{"entries":[{"room_id":"r1","channel_id":"UC","room_name":"r","member_name":"m"}]}}"#,
    )]);
    assert!(matches!(
        fx.client.entry_page(&request).await,
        Err(Error::Decode { .. })
    ));
    fx.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_final_page_rejects_duplicate_and_unusable_subscription_keys() {
    let request = EntryPageRequest {
        limit: 2,
        after: None,
    };
    for data in [
        r#"{"success":true,"data":{"entries":[{"room_id":"r1","channel_id":"UC","room_name":"r","member_name":"m"},{"room_id":"r1","channel_id":"UC","room_name":"s","member_name":"n"}],"next":null}}"#,
        r#"{"success":true,"data":{"entries":[{"room_id":" ","channel_id":"UC","room_name":"r","member_name":"m"}],"next":null}}"#,
        r#"{"success":true,"data":{"entries":[{"room_id":"r1","channel_id":"","room_name":"r","member_name":"m"}],"next":null}}"#,
    ] {
        let fx = fixture(&[(ENTRY_PAGE_PATH, 200, data)]);
        assert!(matches!(
            fx.client.entry_page(&request).await,
            Err(Error::InvalidEntryPage)
        ));
        fx.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_final_page_allows_a_full_set_of_distinct_room_channel_pairs() {
    let request = EntryPageRequest {
        limit: 3,
        after: Some(EntryCursor {
            room_id: "r1".to_owned(),
            channel_id: "UC1".to_owned(),
        }),
    };
    let fx = fixture(&[(
        ENTRY_PAGE_PATH,
        200,
        r#"{"success":true,"data":{"entries":[
            {"room_id":"r1","channel_id":"UC2","room_name":"a","member_name":"m"},
            {"room_id":"r2","channel_id":"UC1","room_name":"b","member_name":"n"},
            {"room_id":"r2","channel_id":"UC2","room_name":"b","member_name":"m"}
        ],"next":null}}"#,
    )]);
    let page = fx.client.entry_page(&request).await.expect("complete page");
    assert_eq!((page.entries.len(), page.next), (3, None));
    fx.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_subscription_lists_are_distinct_from_empty_lists() {
    for missing in [r#"{"success":true}"#, r#"{"success":true,"data":null}"#] {
        let fx = fixture(&[
            ("/internal/alarm/keys", 200, missing),
            ("/internal/alarm/room/1/view", 200, missing),
            (
                "/internal/alarm/room/2/view",
                200,
                r#"{"success":true,"data":[]}"#,
            ),
        ]);
        assert!(matches!(
            fx.client.entries().await,
            Err(Error::Missing { .. })
        ));
        assert!(matches!(
            fx.client.room_view("1").await,
            Err(Error::Missing { .. })
        ));
        assert_eq!(fx.client.room_view("2").await.expect("empty view"), []);
        fx.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_carry_the_key_and_json_and_unwrap_envelopes() {
    let fx = fixture(&SCRIPTS);
    let request = Unsubscribe {
        room_id: "1".to_owned(),
        channel_id: "UC".to_owned(),
        ..Unsubscribe::default()
    };
    assert!(fx.client.unsubscribe(&request).await.expect("remove"));
    let entries = fx.client.entries().await.expect("entries");
    assert_eq!(
        (entries[0].room_id.as_str(), entries[0].member_name.as_str()),
        ("1", "m")
    );
    assert_eq!(fx.client.count().await.expect("count"), 7);
    let seen = fx.seen();
    assert_eq!(
        (
            seen[0].method.as_str(),
            seen[0].path.as_str(),
            seen[0].key.as_str()
        ),
        ("POST", "/internal/alarm/remove", KEY)
    );
    assert_eq!(seen[0].content_type, "application/json");
    assert_eq!(seen[0].body, r#"{"room_id":"1","channel_id":"UC"}"#);
    assert_eq!(
        (seen[1].method.as_str(), seen[1].content_type.as_str()),
        ("GET", "")
    );
    fx.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_envelopes_and_statuses_surface_their_codes() {
    let fx = fixture(&SCRIPTS);
    let failed = fx.client.subscribe(&Subscribe::default()).await;
    assert!(
        matches!(&failed, Err(Error::Failed { message, .. }) if message == "invalid_request"),
        "{failed:?}"
    );
    let unavailable = fx.client.name_room("1", "name").await;
    assert!(
        matches!(&unavailable, Err(Error::Status { status, code, .. }) if status.as_u16() == 503 && code == "alarm_store_unavailable"),
        "{unavailable:?}"
    );
    assert_eq!(fx.seen()[1].body, r#"{"room_id":"1","room_name":"name"}"#);
    fx.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn advance_confirms_rejects_or_forgets_targets() {
    let fx = fixture(&[(
        "/internal/alarm/settings",
        200,
        r#"{"success":true,"data":{"target_minutes":[10,3,1]}}"#,
    )]);
    assert!(
        matches!(fx.client.advance(10, later()).await, Advance::Confirmed(targets) if targets == [10, 3, 1])
    );
    assert_eq!(fx.client.target_minutes(), [10, 3, 1]);
    assert_eq!(fx.seen()[0].body, r#"{"minutes":10}"#);
    fx.stop().await;
    let rejecting = fixture(&[(
        "/internal/alarm/settings",
        400,
        r#"{"success":false,"error":"invalid_request","message":"bad"}"#,
    )]);
    rejecting.client.remember(vec![5, 3, 1]);
    assert!(matches!(
        rejecting.client.advance(0, later()).await,
        Advance::Rejected(_)
    ));
    assert_eq!(rejecting.client.target_minutes(), [5, 3, 1]);
    rejecting.stop().await;
    let unknown = fixture(&[(
        "/internal/alarm/settings",
        503,
        r#"{"success":false,"error":"alarm_store_unavailable"}"#,
    )]);
    unknown.client.remember(vec![5, 3, 1]);
    assert!(matches!(
        unknown.client.advance(7, later()).await,
        Advance::Unknown(_)
    ));
    assert_eq!(unknown.client.target_minutes(), Vec::<u16>::new());
    unknown.stop().await;
}

fn grade() -> EventGradeRequest {
    EventGradeRequest {
        room_id: "1".to_owned(),
        user_id: "2".to_owned(),
        region: GradeRegion::Jp,
        score: 3,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn event_grade_validates_the_region_and_window() {
    let fx = fixture(&[(
        "/internal/alarm/event-grade",
        200,
        r#"{"success":true,"data":{"status":"registered","region":"jp","event_type":"relay","ends_at":"2026-01-02T00:00:00Z","reveals_at":"2026-01-02T00:00:00Z"}}"#,
    )]);
    let registered = fx.client.event_grade(&grade()).await.expect("grade");
    assert!(matches!(
        registered,
        EventGradeResponse::Registered {
            region: GradeRegion::Jp,
            ..
        }
    ));
    let other = EventGradeRequest {
        region: GradeRegion::Us,
        ..grade()
    };
    assert!(matches!(
        fx.client.event_grade(&other).await,
        Err(Error::InvalidGradeResponse)
    ));
    let invalid = EventGradeRequest {
        score: 0,
        ..grade()
    };
    assert!(matches!(
        fx.client.event_grade(&invalid).await,
        Err(Error::InvalidGradeRequest)
    ));
    assert_eq!(
        fx.seen()[0].body,
        r#"{"room_id":"1","user_id":"2","region":"jp","score":3}"#
    );
    fx.stop().await;
}

#[test]
fn grade_responses_reject_unknown_fields_and_bad_windows() {
    let decode = |text: &str| EventGradeResponse::decode(text.as_bytes(), GradeRegion::Jp);
    assert!(decode(r#"{"success":true,"data":{"status":"unavailable","region":"jp"}}"#).is_some());
    for text in [
        r#"{"success":true,"data":{"status":"unavailable","region":"jp"},"x":1}"#,
        r#"{"success":false,"data":{"status":"unavailable","region":"jp"}}"#,
        r#"{"success":true,"data":{"status":"unavailable","region":"jp","event_type":"normal"}}"#,
        r#"{"success":true,"data":{"status":"registered","region":"jp","event_type":"normal","ends_at":"2026-01-02T00:00:00Z","reveals_at":"2026-01-01T00:00:00Z"}}"#,
        r#"{"success":true,"data":{"status":"registered","region":"jp","event_type":"other","ends_at":"2026-01-02T00:00:00Z","reveals_at":"2026-01-03T00:00:00Z"}}"#,
    ] {
        assert!(decode(text).is_none(), "{text}");
    }
}

#[test]
fn origins_must_be_bare_http_or_https() {
    for base in [
        "",
        "ftp://alarm",
        "https://user@alarm",
        "https://alarm/path",
        "https://alarm?x",
        "https://alarm#f",
    ] {
        assert!(
            matches!(super::origin(base), Err(Error::Origin(_))),
            "{base:?}"
        );
    }
    assert_eq!(
        super::origin(" https://alarm:8443/ ").expect("origin"),
        "https://alarm:8443"
    );
    let trust = Trust {
        ca_cert_file: std::path::Path::new("/nonexistent"),
        server_name: "alarm",
    };
    assert!(matches!(
        Client::connect("http://alarm", "", trust),
        Err(Error::Origin(_))
    ));
}

#[tokio::test]
async fn debug_output_hides_the_api_key() {
    let fx = fixture(&[]);
    let rendered = format!("{:?}", fx.client);
    assert!(!rendered.contains(KEY), "{rendered}");
    fx.stop().await;
}
