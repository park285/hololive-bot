use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use hololive_model::contracts::alarm::subscription::{
    self, AdvanceMinutes, COUNT_PATH, ClearRoom, Cleared, ENTRIES_PATH, ENTRY_PAGE_PATH, Entry,
    EntryCount, EntryPage, EntryPageRequest, LiveRooms, ROOM_NAME_PATH, RoomName, RoomSubscription,
    SUBSCRIBE_PATH, Subscribe, Subscribed, TargetMinutes, UNSUBSCRIBE_PATH, Unsubscribe,
    Unsubscribed,
};
use hololive_model::contracts::alarm::{
    EVENT_GRADE_PATH, Envelope, EventGradeRequest, EventGradeResponse,
};
use hololive_shared::failure::Failure;
use hololive_shared::secret::Secret;
use http::{Method, Request, StatusCode};
use http_body_util::Full;
use reqwest::Url;
use serde::Serialize;
use serde::de::DeserializeOwned;

#[cfg(any(test, feature = "test-support"))]
pub mod fixture;
#[cfg(test)]
mod tests;

const TIMEOUT: Duration = Duration::from_secs(10);
const API_KEY: &str = "x-api-key";
const GRADE_LIMIT: usize = 2048;
const BODY_LIMIT: usize = 4 << 20;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Origin(&'static str),
    #[error("alarm-api: {path}")]
    Send {
        path: String,
        source: iris_h3::Error,
    },
    #[error("alarm-api: {path}: timed out")]
    Timeout { path: String },
    #[error("alarm-api: request deadline exceeded")]
    Deadline,
    #[error("alarm-api: {path}: response too large")]
    TooLarge { path: String },
    #[error("alarm-api: {path}: status {}{}", status.as_u16(), code_suffix(code))]
    Status {
        path: String,
        status: StatusCode,
        code: String,
    },
    #[error("alarm-api: {path}: decode envelope")]
    Decode {
        path: String,
        source: serde_json::Error,
    },
    #[error("alarm-api: {path}: {message}")]
    Failed { path: String, message: String },
    #[error("alarm-api: {path}: missing {field}")]
    Missing { path: String, field: &'static str },
    #[error("alarm-api: inconsistent subscription page")]
    InvalidEntryPage,
    #[error("update alarm advance minutes: {0}")]
    Advance(&'static str),
    #[error("configure alarm service H3 transport")]
    Transport(#[source] iris_h3::Error),
    #[error("invalid event grade request")]
    InvalidGradeRequest,
    #[error("event grade registration unavailable")]
    GradeUnavailable,
    #[error("invalid event grade response")]
    InvalidGradeResponse,
}

fn code_suffix(code: &str) -> String {
    if code.is_empty() {
        String::new()
    } else {
        format!(" {code}")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InternalH3Options {
    pub ca_cert_file: String,
    pub server_name: String,
}

#[derive(Clone, Copy, Debug)]
pub struct Trust<'a> {
    pub ca_cert_file: &'a Path,
    pub server_name: &'a str,
}

#[derive(Debug)]
pub enum Advance {
    Confirmed(Vec<u16>),
    Rejected(Error),
    Unknown(Error),
}

#[derive(Debug)]
pub struct Client {
    h3: iris_h3::Client,
    base: String,
    key: Secret,
    targets: Mutex<Vec<u16>>,
    advancing: tokio::sync::Mutex<()>,
}

fn origin(base_url: &str) -> Result<String, Error> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(Error::Origin("alarm service base URL is required"));
    }
    let parsed = Url::parse(base).map_err(|_| Error::Origin("parse alarm service base URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Error::Origin(
            "alarm service URL scheme must be http or https",
        ));
    }
    let authority = base.split_once("://").map_or("", |(_, rest)| {
        rest.split(['/', '?', '#']).next().unwrap_or("")
    });
    if authority.is_empty() || parsed.host_str().is_none_or(str::is_empty) {
        return Err(Error::Origin("alarm service URL must include a host"));
    }
    let extra = !parsed.username().is_empty()
        || parsed.password().is_some()
        || base.contains(['?', '#'])
        || parsed.path() != "/";
    if extra {
        return Err(Error::Origin(
            "alarm service URL must be an origin without credentials, path, query or fragment",
        ));
    }
    Ok(base.to_owned())
}

pub fn check_endpoint(base_url: &str, trust: &Trust<'_>) -> Result<String, Error> {
    let base = origin(base_url)?;
    let url = Url::parse(&base).map_err(|_| Error::Origin("parse alarm service base URL"))?;
    if url.scheme() != "https" {
        return Err(Error::Origin(
            "alarm service URL must use https: the alarm worker serves HTTP/3 only",
        ));
    }
    if trust.ca_cert_file.as_os_str().is_empty() {
        return Err(Error::Origin(
            "HOLOLIVE_INTERNAL_H3_CA_CERT_FILE is required",
        ));
    }
    if trust.server_name.trim().is_empty() {
        return Err(Error::Origin(
            "HOLOLIVE_INTERNAL_H3_SERVER_NAME is required",
        ));
    }
    Ok(base)
}

pub fn connect_provider(
    url: &str,
    api_key: &str,
    internal_h3: &InternalH3Options,
) -> Result<Client, Failure> {
    let url = url.trim();
    if url.is_empty() {
        return Err(Failure::new(
            "alarm provider URL (ALARM_INTERNAL_URL) is required",
        ));
    }
    let trust = Trust {
        ca_cert_file: Path::new(&internal_h3.ca_cert_file),
        server_name: &internal_h3.server_name,
    };
    Client::connect(url, api_key, trust)
        .map_err(|error| Failure::wrap("configure alarm worker client", error))
}

pub async fn within<T>(
    deadline: Instant,
    call: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    tokio::time::timeout_at(deadline.into(), call)
        .await
        .unwrap_or(Err(Error::Deadline))
}

fn status_code(body: &[u8]) -> String {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|value| value.get("error")?.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn error_path(path: &str) -> String {
    if subscription::room_view_target(path).is_some() {
        "/internal/alarm/room/:id/view".to_owned()
    } else {
        path.to_owned()
    }
}

fn failure<T>(path: &str, envelope: &Envelope<'_, T>) -> Error {
    let message = [envelope.message.trim(), envelope.error.trim()]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or("provider returned unsuccessful response");
    Error::Failed {
        path: error_path(path),
        message: message.to_owned(),
    }
}

const fn rejected(status: StatusCode, code: &str) -> bool {
    matches!(
        (status.as_u16(), code.as_bytes()),
        (400, b"invalid_request") | (401, b"unauthorized") | (403, b"forbidden")
    )
}

impl Client {
    pub fn new(h3: iris_h3::Client, base_url: &str, api_key: &str) -> Result<Self, Error> {
        Ok(Self {
            h3,
            base: origin(base_url)?,
            key: Secret::new(api_key.trim()),
            targets: Mutex::new(Vec::new()),
            advancing: tokio::sync::Mutex::new(()),
        })
    }

    pub fn connect(base_url: &str, api_key: &str, trust: Trust<'_>) -> Result<Self, Error> {
        let base = check_endpoint(base_url, &trust)?;
        let url = Url::parse(&base).map_err(|_| Error::Origin("parse alarm service base URL"))?;
        let roots = iris_h3::load_trust_anchors(trust.ca_cert_file).map_err(Error::Transport)?;
        let config = iris_h3::client_config(&roots, iris_h3::QuicSettings::STACK)
            .map_err(Error::Transport)?;
        let h3 = iris_h3::Client::new(
            config,
            iris_h3::ClientOptions {
                host: url
                    .host_str()
                    .unwrap_or_default()
                    .trim_matches(['[', ']'])
                    .to_owned(),
                port: url.port_or_known_default().unwrap_or(443),
                server_name: Some(trust.server_name.trim().to_owned()),
                guard: None,
                handshake_timeout: Some(TIMEOUT),
            },
        );
        Self::new(h3, base_url, api_key)
    }

    async fn exchange<B: Serialize + Sync>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<Bytes, Error> {
        let encoded = body
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|source| Error::Decode {
                path: error_path(path),
                source,
            })?;
        let mut request = Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.base));
        if encoded.is_some() {
            request = request.header(http::header::CONTENT_TYPE, "application/json");
        }
        if !self.key.is_empty() {
            request = request.header(API_KEY, self.key.expose());
        }
        let body = encoded.map_or_default(Bytes::from);
        let request = request
            .body(Full::new(body))
            .map_err(|_| Error::Origin("build alarm request"))?;
        tokio::time::timeout(TIMEOUT, self.round_trip(path, request))
            .await
            .map_err(|_| Error::Timeout {
                path: error_path(path),
            })?
    }

    async fn round_trip(&self, path: &str, request: Request<Full<Bytes>>) -> Result<Bytes, Error> {
        let send = |source| Error::Send {
            path: error_path(path),
            source,
        };
        let mut response = self.h3.send(request).await.map_err(send)?;
        let mut body = Vec::new();
        while let Some(chunk) = response.body.next().await.map_err(send)? {
            if body.len() + chunk.len() > BODY_LIMIT {
                return Err(Error::TooLarge {
                    path: error_path(path),
                });
            }
            body.extend_from_slice(&chunk);
        }
        let status = response.head.status;
        if status.is_success() {
            Ok(Bytes::from(body))
        } else {
            Err(Error::Status {
                path: error_path(path),
                status,
                code: status_code(&body),
            })
        }
    }

    async fn call<B: Serialize + Sync, T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<Option<T>, Error> {
        let raw = self.exchange(method, path, body).await?;
        let envelope: Envelope<'_, T> =
            serde_json::from_slice(&raw).map_err(|source| Error::Decode {
                path: error_path(path),
                source,
            })?;
        if !envelope.success {
            return Err(failure(path, &envelope));
        }
        Ok(envelope.data)
    }

    async fn post<B: Serialize + Sync, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
        field: &'static str,
    ) -> Result<T, Error> {
        self.call(Method::POST, path, Some(body))
            .await?
            .ok_or_else(|| Error::Missing {
                path: error_path(path),
                field,
            })
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<Option<T>, Error> {
        self.call::<(), T>(Method::GET, path, None).await
    }

    pub async fn subscribe(&self, request: &Subscribe) -> Result<bool, Error> {
        let reply: Subscribed = self.post(SUBSCRIBE_PATH, request, "added").await?;
        Ok(reply.added)
    }

    pub async fn unsubscribe(&self, request: &Unsubscribe) -> Result<bool, Error> {
        let reply: Unsubscribed = self.post(UNSUBSCRIBE_PATH, request, "removed").await?;
        Ok(reply.removed)
    }

    pub async fn clear(&self, room_id: &str) -> Result<u64, Error> {
        let request = ClearRoom {
            room_id: room_id.to_owned(),
        };
        let reply: Cleared = self
            .post(subscription::CLEAR_PATH, &request, "deleted")
            .await?;
        Ok(reply.deleted)
    }

    pub async fn room_view(&self, room_id: &str) -> Result<Vec<RoomSubscription>, Error> {
        let path = subscription::room_view_path(room_id);
        self.get(&path).await?.ok_or_else(|| Error::Missing {
            path: error_path(&path),
            field: "data",
        })
    }

    pub async fn live_rooms(&self, channel_id: &str) -> Result<Vec<String>, Error> {
        let channel_id = channel_id.trim();
        if channel_id.is_empty() {
            return Err(Error::Origin("alarm-api: channel_id is required"));
        }
        let path = subscription::live_rooms_path(channel_id);
        let rooms: Option<LiveRooms> = self.get(&path).await?;
        rooms.map(|rooms| rooms.room_ids).ok_or(Error::Missing {
            path,
            field: "room_ids",
        })
    }

    pub async fn entries(&self) -> Result<Vec<Entry>, Error> {
        self.get(ENTRIES_PATH).await?.ok_or_else(|| Error::Missing {
            path: ENTRIES_PATH.to_owned(),
            field: "data",
        })
    }

    pub async fn count(&self) -> Result<u64, Error> {
        let count: Option<EntryCount> = self.get(COUNT_PATH).await?;
        count.map(|count| count.count).ok_or(Error::Missing {
            path: COUNT_PATH.to_owned(),
            field: "count",
        })
    }

    pub async fn entry_page(&self, request: &EntryPageRequest) -> Result<EntryPage, Error> {
        let page: EntryPage = self.post(ENTRY_PAGE_PATH, request, "data").await?;
        if !page.valid_for(request) {
            return Err(Error::InvalidEntryPage);
        }
        Ok(page)
    }

    pub async fn name_room(&self, room_id: &str, room_name: &str) -> Result<(), Error> {
        let request = RoomName {
            room_id: room_id.to_owned(),
            room_name: room_name.to_owned(),
        };
        self.call::<_, serde_json::Value>(Method::PUT, ROOM_NAME_PATH, Some(&request))
            .await?;
        Ok(())
    }

    pub fn target_minutes(&self) -> Vec<u16> {
        self.targets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn remember(&self, targets: Vec<u16>) {
        *self.targets.lock().unwrap_or_else(PoisonError::into_inner) = targets;
    }

    pub async fn advance(&self, minutes: u16, deadline: Instant) -> Advance {
        let Ok(_turn) = tokio::time::timeout_at(deadline.into(), self.advancing.lock()).await
        else {
            return Advance::Rejected(Error::Deadline);
        };
        if Instant::now() >= deadline {
            return Advance::Rejected(Error::Deadline);
        }
        let request = AdvanceMinutes { minutes };
        let path = subscription::ADVANCE_PATH;
        match within(
            deadline,
            self.call::<_, TargetMinutes>(Method::PUT, path, Some(&request)),
        )
        .await
        {
            Ok(Some(reply))
                if !reply.target_minutes.is_empty()
                    && reply.target_minutes.iter().all(|minute| *minute > 0) =>
            {
                self.remember(reply.target_minutes.clone());
                Advance::Confirmed(reply.target_minutes)
            }
            Ok(_) => {
                self.remember(Vec::new());
                Advance::Unknown(Error::Advance("response has no valid target minutes"))
            }
            Err(error) if matches!(&error, Error::Status { status, code, .. } if rejected(*status, code)) => {
                Advance::Rejected(error)
            }
            Err(error) => {
                self.remember(Vec::new());
                Advance::Unknown(error)
            }
        }
    }

    pub async fn event_grade(
        &self,
        request: &EventGradeRequest,
    ) -> Result<EventGradeResponse, Error> {
        if !request.valid() {
            return Err(Error::InvalidGradeRequest);
        }
        let raw = self
            .exchange(Method::POST, EVENT_GRADE_PATH, Some(request))
            .await
            .map_err(|_| Error::GradeUnavailable)?;
        if raw.len() > GRADE_LIMIT {
            return Err(Error::InvalidGradeResponse);
        }
        EventGradeResponse::decode(&raw, request.region).ok_or(Error::InvalidGradeResponse)
    }
}
