use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use hololive_api_shared::acl::{self, Acl};
use hololive_api_shared::alarmhttp::Client;
use hololive_api_shared::alarmhttp::fixture::{self as alarm, Responder, Script};
use hololive_api_shared::officialidentity::Directory;
use hololive_api_shared::scheduleposter::Store;
use hololive_db::postgres::Pool;
use hololive_dbtest::TestDatabase;
use hololive_holodex::Provider;
use hololive_holodex::{CoordinationFuture, Decision, Limiter};
use hololive_http::exposition::Sources;
use hololive_http::httpserver::{BoxError, Router, Running, RuntimeRoutes, Trust};
use hololive_shared::alarmtiming::Settings;
use hololive_shared::health::Health;
use hololive_shared::secret::Secret;
use hololive_store::kakaoroom::DeliveryPauses;
use hololive_store::xspaces::{Cipher, Sessions};
use http::{HeaderMap, Method, Request};
use http_body_util::Full;
use hyper::body::Body;
use serde_json::Value;
use time::OffsetDateTime;
use time::macros::datetime;

use super::super::{Deps, MemberChange, RateLimit, mount_with};
use crate::dispatchops;
use crate::settings::{Applier, Service};

pub const KEY: &str = "admin-key";
const ROLE: &str = "hololive_runtime";

pub const ALARMS: [Script; 4] = [
    (
        "/internal/alarm/room-name",
        200,
        r#"{"success":true,"data":{}}"#,
    ),
    (
        "/internal/alarm/keys",
        200,
        r#"{"success":true,"data":[{"room_id":"1001","room_name":"Room","channel_id":"UC1","member_name":"Suisei"}]}"#,
    ),
    (
        "/internal/alarm/count",
        200,
        r#"{"success":true,"data":{"count":7}}"#,
    ),
    (
        "/internal/alarm/remove",
        200,
        r#"{"success":true,"data":{"removed":false}}"#,
    ),
];

pub fn now() -> OffsetDateTime {
    datetime!(2026-03-05 15:30 UTC)
}

pub struct Allow;

impl Limiter for Allow {
    fn allow<'a>(
        &'a self,
        _bucket: &'a str,
        limit: i64,
        _window: Duration,
    ) -> CoordinationFuture<'a, Decision> {
        Box::pin(async move {
            Ok(Decision {
                allowed: true,
                retry_after: Duration::ZERO,
                current: 1,
                limit,
            })
        })
    }
}

fn streams() -> Provider {
    let defaults = hololive_holodex::Config::default();
    let config = hololive_holodex::Config {
        base_url: "https://127.0.0.1:9/".to_owned(),
        distributed: hololive_holodex::DistributedRateLimit {
            enabled: false,
            ..defaults.distributed.clone()
        },
        ..defaults
    };
    let tls = hololive_holodex::platform_tls().expect("tls");
    let client =
        hololive_holodex::Client::new(config, &Secret::new("key"), tls, None).expect("holodex");
    Provider::new(Arc::new(client), 2)
}

pub struct Sent<'a> {
    pub text: &'a str,
    pub media: &'a str,
}

struct Wiring<'a> {
    changed: &'a Arc<Mutex<Vec<MemberChange>>>,
    now: fn() -> OffsetDateTime,
    settings: &'a Path,
    worker: bool,
    streams: Option<Arc<Provider>>,
}

pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Answer {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("json body")
    }

    pub fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .map_or("", |value| value.to_str().expect("ascii header"))
    }
}

pub struct Harness {
    pub router: Router,
    _db: TestDatabase,
    pub admin: Pool,
    pub changed: Arc<Mutex<Vec<MemberChange>>>,
    pub rate_limit: RateLimit,
    settings: tempfile::TempDir,
    pub alarm: Alarm,
    pub alarms: Arc<Client>,
}

pub struct Alarm {
    _directory: tempfile::TempDir,
    running: Running,
    pub log: alarm::Log,
}

pub struct Setup {
    pub limiter: Arc<dyn Limiter>,
    pub alarms: Responder,
    pub now: fn() -> OffsetDateTime,
    pub worker: bool,
    pub budget: Duration,
    pub streams: Option<Arc<Provider>>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            limiter: Arc::new(Allow),
            alarms: alarm::scripted(&ALARMS),
            now,
            worker: false,
            budget: Duration::from_secs(10),
            streams: None,
        }
    }
}

async fn deps(pool: &Pool, client: &Arc<Client>, wiring: &Wiring<'_>) -> Deps {
    let Wiring {
        changed,
        now,
        settings,
        worker,
        ref streams,
    } = *wiring;
    let defaults = acl::Settings {
        rooms: vec!["1001".to_owned()],
        enabled: true,
        mode: acl::Mode::Whitelist,
    };
    let recorded = Arc::clone(changed);
    Deps {
        pool: pool.clone(),
        directory: Arc::new(Directory::new(pool.clone())),
        alarms: Arc::clone(client),
        acl: Arc::new(Acl::load(pool.clone(), &defaults).await.expect("acl")),
        rooms: None,
        pauses: DeliveryPauses::new(pool.clone()),
        dispatch: dispatchops::Repository::new(pool.clone()),
        sessions: Some(Arc::new(Sessions::new(
            pool.clone(),
            Cipher::new(&[7; 32]).expect("cipher"),
        ))),
        posters: Store::new(pool.clone()),
        collect: Some(Arc::new(|| true)),
        health: Arc::new(Health::new("test-version")),
        settings: Arc::new(
            Service::with_defaults(
                settings.join("settings.json"),
                &Settings {
                    alarm_advance_minutes: 5,
                    target_minutes: vec![5, 3, 1],
                },
            )
            .expect("settings"),
        ),
        applier: Arc::new(Applier::new(worker.then(|| Arc::clone(client)))),
        streams: streams.clone().unwrap_or_else(|| Arc::new(self::streams())),
        on_member_changed: Some(Arc::new(move |change| {
            recorded
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(change);
        })),
        now,
    }
}

fn router(mounted: &super::super::Mount) -> Router {
    Router::runtime(
        Arc::new(Health::new("test-version")),
        Sources::default().metrics(),
        RuntimeRoutes {
            api_key: Secret::new(KEY),
            internal: Some(Arc::clone(&mounted.internal)),
            extra: Some(Arc::clone(&mounted.redirects)),
            trust: Trust::RemoteAddrOnly,
            ..RuntimeRoutes::default()
        },
    )
}

impl Harness {
    pub async fn new() -> Self {
        Self::with(Setup::default()).await
    }

    pub async fn with(setup: Setup) -> Self {
        let db = TestDatabase::new().await;
        let admin = db.pool().clone();
        let pool = db.open_role_pool(ROLE).await;
        let alarm::Fixture {
            directory,
            running,
            client,
            log,
        } = alarm::fixture_with(setup.alarms);
        let client = Arc::new(client);
        let changed = Arc::new(Mutex::new(Vec::new()));
        let settings = tempfile::tempdir().expect("settings dir");
        let mounted = mount_with(
            deps(
                &pool,
                &client,
                &Wiring {
                    changed: &changed,
                    now: setup.now,
                    settings: settings.path(),
                    worker: setup.worker,
                    streams: setup.streams,
                },
            )
            .await,
            RateLimit::new(setup.limiter),
            setup.budget,
        );
        Self {
            router: router(&mounted),
            _db: db,
            admin,
            changed,
            rate_limit: mounted.rate_limit,
            settings,
            alarm: Alarm {
                _directory: directory,
                running,
                log,
            },
            alarms: client,
        }
    }

    pub async fn send(&self, method: Method, path: &str, body: Option<&str>) -> Answer {
        let sent = body.map(|text| Sent {
            text,
            media: "application/json",
        });
        self.send_as(method, path, sent).await
    }

    pub async fn send_as(&self, method: Method, path: &str, sent: Option<Sent<'_>>) -> Answer {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("x-api-key", KEY);
        if let Some(media) = sent
            .as_ref()
            .map(|sent| sent.media)
            .filter(|media| !media.is_empty())
        {
            request = request.header("content-type", media);
        }
        let text = sent.map_or("", |sent| sent.text);
        let body = Full::new(Bytes::from(text.to_owned()));
        self.request(request.body(body).expect("request")).await
    }

    pub async fn get(&self, path: &str) -> Answer {
        self.send(Method::GET, path, None).await
    }

    pub async fn request<B>(&self, request: Request<B>) -> Answer
    where
        B: Body<Data = Bytes> + Send + 'static,
        B::Error: Into<BoxError>,
    {
        let peer: SocketAddr = "192.0.2.1:1234".parse().expect("peer");
        let reply = self.router.respond(request, Some(peer)).await;
        let (parts, body) = reply.into_parts();
        Answer {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body,
        }
    }

    pub fn settings_dir(&self) -> &Path {
        self.settings.path()
    }

    pub fn changes(&self) -> Vec<MemberChange> {
        self.changed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn changed(&self) -> Vec<i32> {
        self.changes()
            .into_iter()
            .filter_map(|change| match change {
                MemberChange::Profile(id) => Some(id),
                MemberChange::Aliases(_) => None,
            })
            .collect()
    }

    pub fn alarm_paths(&self) -> Vec<String> {
        self.alarm
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|seen| format!("{} {} {}", seen.method, seen.path, seen.body))
            .collect()
    }

    pub async fn stop(self) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        self.alarm
            .running
            .shutdown(deadline)
            .await
            .expect("shutdown");
    }
}
