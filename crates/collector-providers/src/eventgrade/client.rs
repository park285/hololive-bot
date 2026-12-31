use std::collections::{HashMap, HashSet};
#[cfg(test)]
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use hololive_model::contracts::eventgrade::BOARD_KIND_SCORE;
use http::header::{CONTENT_TYPE, TE};
use http::{HeaderMap, HeaderValue, Method, Request, StatusCode, Uri};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::client::conn::http2;
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use thiserror::Error;
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};
use tokio_rustls::TlsConnector;
use zeroize::{Zeroize, Zeroizing};

use super::crypto::{EPOCH_TICKS, UPSTREAM_LIMIT, decrypt_proto, encrypt_proto};
use super::proto::{
    ProtoError, encode_string_field, grade_observation, parse_event_catalog_snapshot,
    parse_grade_rows, parse_login, parse_master, valid_id, validate_grade_rows,
};
use super::runner::GameClient;
use super::secret::{self, GameConfig};
use super::wire::{
    BorderQuery, BorderResponse, CatalogResponse, PROTOCOL_VERSION, WireBinding, WireBorder,
};

const GRPC_TYPE: &str = "application/grpc+proto-enc";
const CALL_TIMEOUT: Duration = Duration::from_secs(8);
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_QUARANTINE_BATCH: usize = 128;

const LOGIN_PATH: &str = "/rpc.api.Auth/Login";
const MASTER_PATH: &str = "/rpc.api.Master/Get";
const CATALOG_PATH: &str = "/rpc.api.Event/ListEventInfo";
const GRADE_PATH: &str = "/rpc.api.Marathon/ListMarathonScoreRankingGrade";

struct Profile {
    region: &'static str,
    host: &'static str,
    bundle: &'static str,
    lang: &'static str,
}

const PROFILES: [Profile; 3] = [
    Profile {
        region: "jp",
        host: "jp.game-hololive-dreams.com",
        bundle: "game.qualiarts.hololive.dreams.jp",
        lang: "jpn",
    },
    Profile {
        region: "us",
        host: "us.game-hololive-dreams.com",
        bundle: "game.qualiarts.hololive.dreams.com",
        lang: "eng",
    },
    Profile {
        region: "as",
        host: "as.game-hololive-dreams.com",
        bundle: "game.qualiarts.hololive.dreams.com",
        lang: "eng",
    },
];

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ClientError {
    #[error("event grade secret file unavailable")]
    SecretUnavailable,
    #[error("event grade secret must be a private read-only regular file")]
    SecretNotPrivate,
    #[error("invalid event grade secret document")]
    SecretDocument,
    #[error("invalid event grade credentials")]
    SecretCredentials,
    #[error("event grade TLS configuration failed: {0}")]
    Tls(String),
    #[error("invalid event grade request")]
    RequestInvalid,
    #[error("event grade client is closed")]
    Closed,
    #[error("event grade upstream error: {0}")]
    Upstream(String),
}

#[derive(Debug)]
enum UpstreamError {
    Transport,
    ResponseLimit,
    Http(u16),
    Grpc(Option<u16>),
    Protocol,
    Session,
    ChapterUnavailable,
    Proto(ProtoError),
}

impl UpstreamError {
    fn status_code(&self) -> String {
        match self {
            Self::Transport => "upstream_transport".to_owned(),
            Self::ResponseLimit => "upstream_response_limit".to_owned(),
            Self::Http(status) => format!("upstream_http_{status}"),
            Self::Grpc(_) => "upstream_grpc".to_owned(),
            Self::Protocol => "upstream_protocol".to_owned(),
            Self::Session => "upstream_session".to_owned(),
            Self::ChapterUnavailable => "upstream_chapter_unavailable".to_owned(),
            Self::Proto(error) => error.status_code().to_owned(),
        }
    }

    const fn is_auth_rejection(&self) -> bool {
        matches!(self, Self::Http(401) | Self::Grpc(Some(16)))
    }
}

impl From<ProtoError> for UpstreamError {
    fn from(error: ProtoError) -> Self {
        Self::Proto(error)
    }
}

#[derive(Clone)]
enum Transport {
    Tls {
        host: &'static str,
        tls: Arc<ClientConfig>,
    },
    #[cfg(test)]
    Plain(SocketAddr),
}

impl std::fmt::Debug for Transport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tls { host, .. } => formatter
                .debug_struct("Tls")
                .field("host", host)
                .finish_non_exhaustive(),
            #[cfg(test)]
            Self::Plain(addr) => formatter.debug_tuple("Plain").field(addr).finish(),
        }
    }
}

struct LiveConnection {
    sender: http2::SendRequest<Full<Bytes>>,
    driver: JoinHandle<()>,
    last_used: Instant,
}

impl LiveConnection {
    fn usable(&self) -> bool {
        !self.sender.is_closed() && self.last_used.elapsed() < IDLE_TIMEOUT
    }
}

impl Drop for LiveConnection {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

struct RegionSession {
    region: &'static str,
    authority: String,
    scheme: &'static str,
    bundle: &'static str,
    lang: &'static str,
    app_version: Zeroizing<String>,
    api_secret: Zeroizing<Vec<u8>>,
    credential: Zeroizing<Vec<u8>>,
    token: Zeroizing<String>,
    master: Zeroizing<String>,
    catalog: HashMap<String, String>,
    bindings_valid: bool,
    blocked: Vec<String>,
    blocked_set: HashSet<String>,
    last_ticks: u64,
    transport: Transport,
    connection: Option<LiveConnection>,
}

impl Drop for RegionSession {
    fn drop(&mut self) {
        self.connection = None;
        self.token.zeroize();
        self.master.zeroize();
    }
}

impl RegionSession {
    fn new(profile: &Profile, config: &GameConfig, tls: Arc<ClientConfig>) -> Self {
        Self {
            region: profile.region,
            authority: profile.host.to_owned(),
            scheme: "https",
            bundle: profile.bundle,
            lang: profile.lang,
            app_version: Zeroizing::new(config.app_version().to_owned()),
            api_secret: Zeroizing::new(config.api_secret().to_vec()),
            credential: Zeroizing::new(
                config
                    .credential(profile.region)
                    .unwrap_or_default()
                    .to_vec(),
            ),
            token: Zeroizing::new(String::new()),
            master: Zeroizing::new(String::new()),
            catalog: HashMap::new(),
            bindings_valid: true,
            blocked: Vec::new(),
            blocked_set: HashSet::new(),
            last_ticks: 0,
            transport: Transport::Tls {
                host: profile.host,
                tls,
            },
            connection: None,
        }
    }

    #[cfg(test)]
    fn new_plain(
        region: &'static str,
        addr: SocketAddr,
        config: &GameConfig,
        token: &str,
        master: &str,
    ) -> Self {
        let profile = PROFILES
            .iter()
            .find(|candidate| candidate.region == region)
            .expect("known region");
        Self {
            region: profile.region,
            authority: addr.to_string(),
            scheme: "http",
            bundle: profile.bundle,
            lang: profile.lang,
            app_version: Zeroizing::new(config.app_version().to_owned()),
            api_secret: Zeroizing::new(config.api_secret().to_vec()),
            credential: Zeroizing::new(config.credential(region).unwrap_or_default().to_vec()),
            token: Zeroizing::new(token.to_owned()),
            master: Zeroizing::new(master.to_owned()),
            catalog: HashMap::new(),
            bindings_valid: true,
            blocked: Vec::new(),
            blocked_set: HashSet::new(),
            last_ticks: 0,
            transport: Transport::Plain(addr),
            connection: None,
        }
    }

    fn next_request_id(&mut self, now_ms: i64) -> String {
        let now_ticks = ticks_from_unix_ms(now_ms);
        self.last_ticks = if now_ticks > self.last_ticks {
            now_ticks
        } else {
            self.last_ticks.saturating_add(1)
        };
        self.last_ticks.to_string()
    }

    fn block(&mut self, chapter_id: String) {
        self.catalog.remove(&chapter_id);
        if self.blocked_set.insert(chapter_id.clone()) {
            self.blocked.push(chapter_id);
        }
    }

    fn unblock(&mut self, conflicts: &[String]) {
        for chapter_id in conflicts {
            if self.blocked_set.remove(chapter_id) {
                self.blocked.retain(|item| item != chapter_id);
            }
        }
    }

    async fn checkout(&mut self) -> Result<LiveConnection, UpstreamError> {
        match self.connection.take() {
            Some(connection) if connection.usable() => Ok(connection),
            _ => dial(&self.transport).await,
        }
    }

    async fn call(
        &mut self,
        path: &str,
        proto: &[u8],
        authenticated: bool,
        clock: &Clock,
    ) -> Result<(i64, Zeroizing<Vec<u8>>), UpstreamError> {
        let started_ms = clock();
        let request_id = if authenticated {
            if self.token.is_empty() || self.master.is_empty() {
                return Err(UpstreamError::Session);
            }
            Some(self.next_request_id(started_ms))
        } else {
            None
        };
        let body = encrypt_proto(proto, &self.api_secret, ticks_from_unix_ms(started_ms))
            .map_err(|_| UpstreamError::Protocol)?;
        let uri = Uri::builder()
            .scheme(self.scheme)
            .authority(self.authority.as_str())
            .path_and_query(path)
            .build()
            .map_err(|_| UpstreamError::Protocol)?;
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(CONTENT_TYPE, GRPC_TYPE)
            .header(TE, "trailers")
            .header("grpc-accept-encoding", "identity")
            .header("x-app-version", self.app_version.as_str())
            .header("x-app-bundle-id", self.bundle)
            .header("x-app-lang-type", self.lang)
            .header("x-app-os-type", "Android")
            .header("x-app-store-type", "GooglePlay");
        if let Some(request_id) = request_id {
            builder = builder
                .header("x-app-auth-token", self.token.as_str())
                .header("x-app-master-version", self.master.as_str())
                .header("x-app-request-id", request_id);
        }
        let request = builder
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| UpstreamError::Protocol)?;

        let mut connection = self.checkout().await?;
        connection
            .sender
            .ready()
            .await
            .map_err(|_| UpstreamError::Transport)?;
        let response = connection
            .sender
            .send_request(request)
            .await
            .map_err(|_| UpstreamError::Transport)?;
        connection.last_used = Instant::now();

        let (parts, body) = response.into_parts();
        if let Err(rejected) = check_response_headers(parts.status, &parts.headers) {
            self.connection = Some(connection);
            return Err(rejected);
        }
        let (raw, trailers) = read_grpc_body(body).await?;
        self.connection = Some(connection);
        check_grpc_status(&parts.headers, trailers.as_ref())?;
        let decrypted =
            decrypt_proto(&raw, &self.api_secret).map_err(|_| UpstreamError::Protocol)?;
        Ok((started_ms, decrypted))
    }

    async fn authenticate(&mut self, clock: &Clock) -> Result<(), UpstreamError> {
        if !self.token.is_empty() && !self.master.is_empty() {
            return Ok(());
        }
        let login_payload = Zeroizing::new(encode_string_field(1, &self.credential));
        let (_, login_proto) = self.call(LOGIN_PATH, &login_payload, false, clock).await?;
        let token = parse_login(&login_proto)?;
        let (_, master_proto) = self.call(MASTER_PATH, b"", false, clock).await?;
        let master = parse_master(&master_proto)?;
        self.token = token;
        self.master = master;
        Ok(())
    }

    async fn authenticated_call(
        &mut self,
        path: &str,
        proto: &[u8],
        clock: &Clock,
    ) -> Result<(i64, Zeroizing<Vec<u8>>), UpstreamError> {
        for attempt in 0..2 {
            let outcome = async {
                self.authenticate(clock).await?;
                self.call(path, proto, true, clock).await
            }
            .await;
            match outcome {
                Ok(response) => return Ok(response),
                Err(error) if error.is_auth_rejection() => {
                    self.token.zeroize();
                    self.master.zeroize();
                    if attempt == 1 {
                        return Err(error);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(UpstreamError::Transport)
    }

    async fn catalog(&mut self, clock: &Clock) -> Result<CatalogResponse, UpstreamError> {
        let (_, proto) = self.authenticated_call(CATALOG_PATH, b"", clock).await?;
        let snapshot = match parse_event_catalog_snapshot(&proto) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.catalog.clear();
                self.bindings_valid = false;
                return Err(error.into());
            }
        };

        let eligible: HashSet<&str> = snapshot
            .chapters
            .iter()
            .map(|chapter| chapter.chapter_id.as_str())
            .collect();
        let mut conflicts = snapshot.conflicts;
        let mut conflict_set: HashSet<String> = conflicts.iter().cloned().collect();
        for binding in &snapshot.bindings {
            let mismatched = self
                .catalog
                .get(&binding.chapter_id)
                .is_some_and(|stored| stored != &binding.event_id);
            if (!eligible.contains(binding.chapter_id.as_str()) || mismatched)
                && conflict_set.insert(binding.chapter_id.clone())
            {
                conflicts.push(binding.chapter_id.clone());
            }
        }
        for chapter_id in conflicts {
            self.block(chapter_id);
        }

        let chapters: Vec<_> = snapshot
            .chapters
            .into_iter()
            .filter(|chapter| !self.blocked_set.contains(&chapter.chapter_id))
            .collect();
        let bindings: Vec<WireBinding> = snapshot
            .bindings
            .into_iter()
            .filter(|binding| !self.blocked_set.contains(&binding.chapter_id))
            .collect();
        for binding in &bindings {
            self.catalog
                .insert(binding.chapter_id.clone(), binding.event_id.clone());
        }
        for chapter in &chapters {
            self.catalog
                .insert(chapter.chapter_id.clone(), chapter.event_id.clone());
        }
        self.bindings_valid = true;

        let quarantines: Vec<String> = self
            .blocked
            .iter()
            .take(MAX_QUARANTINE_BATCH)
            .cloned()
            .collect();
        let quarantine_pending = self.blocked.len() > quarantines.len();
        Ok(CatalogResponse {
            version: PROTOCOL_VERSION,
            region: self.region.to_owned(),
            chapters: Some(chapters),
            bindings: Some(bindings),
            conflicts: Some(quarantines),
            quarantine_pending: Some(quarantine_pending),
        })
    }

    async fn border(
        &mut self,
        query: &BorderQuery,
        clock: &Clock,
    ) -> Result<BorderResponse, UpstreamError> {
        if !self.bindings_valid || self.blocked_set.contains(&query.chapter_id) {
            return Err(UpstreamError::ChapterUnavailable);
        }
        match self.catalog.get(&query.chapter_id) {
            Some(stored) if stored != &query.event_id => {
                return Err(UpstreamError::ChapterUnavailable);
            }
            Some(_) => {}
            None => {
                let observed_ms = i64::try_from(
                    query.binding_observed_at.get().unix_timestamp_nanos() / 1_000_000,
                )
                .map_err(|_| UpstreamError::ChapterUnavailable)?;
                if observed_ms > clock() {
                    return Err(UpstreamError::ChapterUnavailable);
                }
                self.catalog
                    .insert(query.chapter_id.clone(), query.event_id.clone());
            }
        }
        let request = encode_string_field(1, query.chapter_id.as_bytes());
        let (started_ms, proto) = self.authenticated_call(GRADE_PATH, &request, clock).await?;
        let mut ranks = parse_grade_rows(&proto)?;
        validate_grade_rows(&mut ranks)?;
        let (started_at, observed_at, is_final) =
            grade_observation(started_ms, clock(), query.final_after)?;
        Ok(BorderResponse {
            version: PROTOCOL_VERSION,
            border: WireBorder {
                region: self.region.to_owned(),
                event_id: query.event_id.clone(),
                chapter_id: query.chapter_id.clone(),
                board_kind: BOARD_KIND_SCORE.to_owned(),
                started_at,
                observed_at,
                is_final: Some(is_final),
                ranks: Some(ranks),
            },
        })
    }
}

type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

type Sessions = HashMap<&'static str, RegionSession>;

pub struct Client {
    sessions: Mutex<Option<Sessions>>,
    clock: Clock,
    call_timeout: Duration,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Client").finish_non_exhaustive()
    }
}

impl Client {
    pub fn open(secret_path: &Path) -> Result<Self, ClientError> {
        let config = secret::read(secret_path)?;
        let mut tls = hololive_shared::tls::platform_client_config()
            .map_err(|error| ClientError::Tls(error.to_string()))?;
        tls.alpn_protocols = vec![b"h2".to_vec()];
        let tls = Arc::new(tls);
        let sessions = PROFILES
            .iter()
            .map(|profile| {
                (
                    profile.region,
                    RegionSession::new(profile, &config, Arc::clone(&tls)),
                )
            })
            .collect();
        Ok(Self {
            sessions: Mutex::new(Some(sessions)),
            clock: Arc::new(system_now_ms),
            call_timeout: CALL_TIMEOUT,
        })
    }

    #[cfg(test)]
    fn open_plain(
        addr: SocketAddr,
        config: &GameConfig,
        token: &str,
        master: &str,
        clock: Clock,
    ) -> Self {
        let sessions = PROFILES
            .iter()
            .map(|profile| {
                (
                    profile.region,
                    RegionSession::new_plain(profile.region, addr, config, token, master),
                )
            })
            .collect();
        Self {
            sessions: Mutex::new(Some(sessions)),
            clock,
            call_timeout: CALL_TIMEOUT,
        }
    }

    #[cfg(test)]
    const fn with_call_timeout(mut self, call_timeout: Duration) -> Self {
        self.call_timeout = call_timeout;
        self
    }

    pub async fn close(&self) {
        *self.sessions.lock().await = None;
    }
}

fn open_session<'a>(
    sessions: &'a mut Option<Sessions>,
    region: &str,
) -> Result<&'a mut RegionSession, ClientError> {
    sessions
        .as_mut()
        .ok_or(ClientError::Closed)?
        .get_mut(region)
        .ok_or(ClientError::RequestInvalid)
}

impl GameClient for &Client {
    async fn catalog(&self, region: &str) -> Result<CatalogResponse, ClientError> {
        let mut sessions = self.sessions.lock().await;
        let session = open_session(&mut sessions, region)?;
        timeout(self.call_timeout, session.catalog(&self.clock))
            .await
            .unwrap_or(Err(UpstreamError::Transport))
            .map_err(|error| ClientError::Upstream(error.status_code()))
    }

    async fn border(&self, query: &BorderQuery) -> Result<BorderResponse, ClientError> {
        if !valid_id(&query.event_id) || !valid_id(&query.chapter_id) {
            return Err(ClientError::RequestInvalid);
        }
        let mut sessions = self.sessions.lock().await;
        let session = open_session(&mut sessions, &query.region)?;
        timeout(self.call_timeout, session.border(query, &self.clock))
            .await
            .unwrap_or(Err(UpstreamError::Transport))
            .map_err(|error| ClientError::Upstream(error.status_code()))
    }

    async fn acknowledge(&self, region: &str, conflicts: &[String]) -> Result<(), ClientError> {
        if conflicts.len() > MAX_QUARANTINE_BATCH {
            return Err(ClientError::RequestInvalid);
        }
        let mut seen = HashSet::with_capacity(conflicts.len());
        for conflict in conflicts {
            if !valid_id(conflict) || !seen.insert(conflict.as_str()) {
                return Err(ClientError::RequestInvalid);
            }
        }
        let mut sessions = self.sessions.lock().await;
        open_session(&mut sessions, region)?.unblock(conflicts);
        Ok(())
    }
}

async fn dial(transport: &Transport) -> Result<LiveConnection, UpstreamError> {
    let (sender, driver) = match transport {
        Transport::Tls { host, tls } => {
            let tcp = TcpStream::connect((*host, 443))
                .await
                .map_err(|_| UpstreamError::Transport)?;
            let server_name = ServerName::try_from(*host).map_err(|_| UpstreamError::Transport)?;
            let tls_stream = TlsConnector::from(Arc::clone(tls))
                .connect(server_name, tcp)
                .await
                .map_err(|_| UpstreamError::Transport)?;
            let (sender, connection) =
                http2::handshake(TokioExecutor::new(), TokioIo::new(tls_stream))
                    .await
                    .map_err(|_| UpstreamError::Transport)?;
            let driver = tokio::spawn(async move {
                let _ = connection.await;
            });
            (sender, driver)
        }
        #[cfg(test)]
        Transport::Plain(addr) => {
            let tcp = TcpStream::connect(*addr)
                .await
                .map_err(|_| UpstreamError::Transport)?;
            let (sender, connection) = http2::handshake(TokioExecutor::new(), TokioIo::new(tcp))
                .await
                .map_err(|_| UpstreamError::Transport)?;
            let driver = tokio::spawn(async move {
                let _ = connection.await;
            });
            (sender, driver)
        }
    };
    Ok(LiveConnection {
        sender,
        driver,
        last_used: Instant::now(),
    })
}

fn check_response_headers(status: StatusCode, headers: &HeaderMap) -> Result<(), UpstreamError> {
    if status != StatusCode::OK {
        return Err(UpstreamError::Http(status.as_u16()));
    }
    let mut content_types = headers.get_all(CONTENT_TYPE).iter();
    match (content_types.next(), content_types.next()) {
        (Some(value), None) if value.as_bytes() == GRPC_TYPE.as_bytes() => Ok(()),
        _ => Err(UpstreamError::Protocol),
    }
}

fn check_grpc_status(
    headers: &HeaderMap,
    trailers: Option<&HeaderMap>,
) -> Result<(), UpstreamError> {
    let header_values: Vec<&HeaderValue> = headers.get_all("grpc-status").iter().collect();
    let trailer_values: Vec<&HeaderValue> =
        trailers.map_or_default(|map| map.get_all("grpc-status").iter().collect());
    if header_values.len() > 1 || trailer_values.len() > 1 {
        return Err(UpstreamError::Protocol);
    }
    if !header_values.is_empty() && !trailer_values.is_empty() {
        return Err(UpstreamError::Protocol);
    }
    let status = trailer_values.first().or_else(|| header_values.first());
    match status.map(|value| value.as_bytes()) {
        Some(b"0") => Ok(()),
        Some(b"16") => Err(UpstreamError::Grpc(Some(16))),
        _ => Err(UpstreamError::Grpc(None)),
    }
}

async fn read_grpc_body(mut body: Incoming) -> Result<(Vec<u8>, Option<HeaderMap>), UpstreamError> {
    let mut data = Vec::new();
    let mut trailers = None;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|error| {
            tracing::warn!(error = ?error, "event grade response read failed");
            UpstreamError::Transport
        })?;
        match frame.into_data() {
            Ok(chunk) => {
                if data.len().saturating_add(chunk.len()) > UPSTREAM_LIMIT {
                    return Err(UpstreamError::ResponseLimit);
                }
                data.extend_from_slice(&chunk);
            }
            Err(frame) => {
                if let Ok(map) = frame.into_trailers() {
                    trailers = Some(map);
                }
            }
        }
    }
    Ok((data, trailers))
}

fn system_now_ms() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}

fn ticks_from_unix_ms(unix_ms: i64) -> u64 {
    u64::try_from(unix_ms)
        .unwrap_or(0)
        .saturating_mul(10_000)
        .saturating_add(EPOCH_TICKS)
}

#[cfg(test)]
mod tests;
