mod alarms;
mod dispatch;
mod limit;
mod members;
mod names;
mod posters;
mod redirect;
mod reply;
mod request;
mod rooms;
mod router;
mod sessions;
mod settings;
mod stats;
mod streams;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use hololive_api_shared::acl::Acl;
use hololive_api_shared::alarmhttp;
use hololive_api_shared::officialidentity::Directory;
use hololive_api_shared::scheduleposter::Store;
use hololive_db::postgres::{Lease, Pool};
use hololive_holodex::Provider;
use hololive_http::httpserver::{
    self, ClientIp, Extra, MAX_BODY_BYTES, Payload, Reply, Route, StreamBody,
};
use hololive_shared::health::Health;
use hololive_store::kakaoroom::DeliveryPauses;
use hololive_store::member;
use hololive_store::xspaces::Sessions;
use http::request::Parts;
use http::{HeaderValue, StatusCode};
use time::OffsetDateTime;

use crate::{dispatchops, settings as adminsettings};

pub use limit::RateLimit;

use request::Call;
use router::{Endpoint, Matched, Resolution};

const BUDGET: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberChange {
    Profile(i32),
    Aliases(i32),
}

pub type OnMemberChanged = Arc<dyn Fn(MemberChange) + Send + Sync>;
pub type Collect = Arc<dyn Fn() -> bool + Send + Sync>;

pub struct Deps {
    pub pool: Pool,
    pub directory: Arc<Directory>,
    pub alarms: Arc<alarmhttp::Client>,
    pub acl: Arc<Acl>,
    pub rooms: Option<iris_client::Client>,
    pub pauses: DeliveryPauses,
    pub dispatch: dispatchops::Repository,
    pub sessions: Option<Arc<Sessions>>,
    pub posters: Store,
    pub collect: Option<Collect>,
    pub health: Arc<Health>,
    pub settings: Arc<adminsettings::Service>,
    pub applier: Arc<adminsettings::Applier>,
    pub streams: Arc<Provider>,
    pub on_member_changed: Option<OnMemberChanged>,
    pub now: fn() -> OffsetDateTime,
}

pub struct Mount {
    pub internal: Extra,
    pub redirects: Extra,
    pub rate_limit: RateLimit,
}

pub fn mount(deps: Deps, rate_limit: RateLimit) -> Mount {
    mount_with(deps, rate_limit, BUDGET)
}

fn mount_with(deps: Deps, rate_limit: RateLimit, budget: Duration) -> Mount {
    let settings = settings::Gate::new(Arc::clone(&deps.settings), Arc::clone(&deps.applier));
    let api = Arc::new(Api {
        deps,
        settings,
        limit: rate_limit.clone(),
        budget,
    });
    let internal: Extra =
        Arc::new(
            move |parts: &Parts| match router::resolve(&parts.method, parts.uri.path()) {
                Resolution::Matched(matched) => Some(Arc::clone(&api).route(parts, matched)),
                Resolution::NotFound => Some(fixed(not_found())),
                Resolution::Redirect { .. } | Resolution::BadRequest => None,
            },
        );
    let redirects: Extra =
        Arc::new(
            |parts: &Parts| match router::resolve(&parts.method, parts.uri.path()) {
                Resolution::Redirect { status, path } => Some(fixed(redirect::reply(
                    status,
                    &path,
                    parts.uri.query(),
                    &parts.headers,
                ))),
                Resolution::BadRequest => Some(fixed(bad_request())),
                Resolution::Matched(_) | Resolution::NotFound => None,
            },
        );
    Mount {
        internal,
        redirects,
        rate_limit,
    }
}

struct Api {
    deps: Deps,
    settings: settings::Gate,
    limit: RateLimit,
    budget: Duration,
}

impl Api {
    fn deadline(&self) -> Instant {
        Instant::now() + self.budget
    }

    async fn member_lease(&self, deadline: Instant) -> Result<Lease, member::Error> {
        self.deps
            .pool
            .acquire_until(deadline)
            .await
            .map_err(member::Error::Query)
    }

    fn route(self: Arc<Self>, parts: &Parts, matched: Matched) -> Route {
        let ip = parts
            .extensions
            .get::<ClientIp>()
            .map_or_else(String::new, |ip| ip.0.clone());
        let query = parts.uri.query().unwrap_or_default().to_owned();
        let endpoint = matched.endpoint;
        let mut types = parts.headers.get_all(http::header::CONTENT_TYPE).iter();
        let content_type = types
            .next()
            .filter(|_| {
                endpoint != Endpoint::Poster(router::Poster::Upload)
                    || (types.next().is_none()
                        && !parts.headers.contains_key(http::header::CONTENT_ENCODING))
            })
            .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
        let param = matched.param;
        Route::streamed(Box::new(move |body: StreamBody| {
            Box::pin(async move {
                let quota = match self.limit.admit(&ip).await {
                    Ok(quota) => quota,
                    Err(rejected) => return rejected,
                };
                let call = Call {
                    endpoint,
                    param,
                    query,
                    content_type,
                    payload: Payload::read(body, body_limit(endpoint)).await,
                };
                let mut reply = self.detached(call).await;
                quota.stamp(&mut reply);
                reply
            })
        }))
    }

    async fn detached(self: Arc<Self>, call: Call) -> Reply {
        tokio::spawn(self.owned(call))
            .await
            .unwrap_or_else(|error| reply::internal("Admin request failed", &error))
    }

    async fn owned(self: Arc<Self>, call: Call) -> Reply {
        self.handle(call).await
    }

    async fn handle(&self, call: Call) -> Reply {
        match call.endpoint {
            Endpoint::Member(route) => members::handle(self, route, &call).await,
            Endpoint::Alarm(route) => alarms::handle(self, route, &call).await,
            Endpoint::Dispatch(route) => dispatch::handle(&self.deps.dispatch, route, &call).await,
            Endpoint::Room(route) => rooms::handle(self, route, &call).await,
            Endpoint::Poster(route) => posters::handle(self, route, call).await,
            Endpoint::Stats
            | Endpoint::XSession
            | Endpoint::SubmitXSession
            | Endpoint::LiveStreams
            | Endpoint::UpcomingStreams
            | Endpoint::Settings
            | Endpoint::UpdateSettings
            | Endpoint::RoomName => self.operate(&call).await,
        }
    }

    async fn operate(&self, call: &Call) -> Reply {
        match call.endpoint {
            Endpoint::Stats => stats::handle(self).await,
            Endpoint::XSession | Endpoint::SubmitXSession => {
                sessions::handle(self.deps.sessions.as_deref(), call).await
            }
            Endpoint::LiveStreams | Endpoint::UpcomingStreams => {
                streams::handle(&self.deps.streams, call).await
            }
            Endpoint::Settings | Endpoint::UpdateSettings => {
                self.settings.handle(call, self.budget).await
            }
            _ => names::room_name(&self.deps.alarms, call, self.budget).await,
        }
    }
}

const fn body_limit(endpoint: Endpoint) -> u64 {
    match endpoint {
        Endpoint::Dispatch(dispatch) => dispatch::body_limit(dispatch),
        Endpoint::Poster(poster) => posters::body_limit(poster),
        Endpoint::SubmitXSession => sessions::BODY_LIMIT,
        Endpoint::Member(_)
        | Endpoint::Alarm(_)
        | Endpoint::Room(_)
        | Endpoint::UpdateSettings
        | Endpoint::RoomName => MAX_BODY_BYTES,
        Endpoint::Stats
        | Endpoint::LiveStreams
        | Endpoint::UpcomingStreams
        | Endpoint::Settings
        | Endpoint::XSession => 0,
    }
}

fn fixed(reply: Reply) -> Route {
    Route::new(Box::new(move |_| Box::pin(async move { reply }))).with_body_limit(0)
}

fn not_found() -> Reply {
    httpserver::error(StatusCode::NOT_FOUND, "not_found", "endpoint not found")
}

fn bad_request() -> Reply {
    let mut reply = http::Response::new(Bytes::from_static(b"400 Bad Request"));
    *reply.status_mut() = StatusCode::BAD_REQUEST;
    reply.headers_mut().insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    reply
}

fn percent_decode(raw: &str, plus: u8) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(raw.len());
    let mut bytes = raw.bytes();
    while let Some(byte) = bytes.next() {
        decoded.push(match byte {
            b'+' => plus,
            b'%' => hex(bytes.next()?)? << 4 | hex(bytes.next()?)?,
            other => other,
        });
    }
    Some(decoded)
}

const fn hex(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}
