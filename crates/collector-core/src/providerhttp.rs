#[cfg(test)]
mod tests;

mod response;
mod status;
mod url;

use std::error::Error as StdError;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass, Provider};
use hololive_shared::{httpclientmetrics, mediatype};
use http::{HeaderMap, Method};
use reqwest::Url;
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::sync::Semaphore;

use crate::collecterr::{self, CollectError};

pub use url::BaseUrl;

pub fn allowed_json(header: &str) -> bool {
    mediatype::essence(header).is_some_and(|media| media == "application/json")
}

#[cfg_attr(test, derive(Debug))]
pub struct JsonDocument(String);

impl JsonDocument {
    pub fn parse(body: Bytes) -> Option<Self> {
        let text = String::from_utf8(body.into()).ok()?;
        hololive_shared::strictjson::GO_SYNTAX
            .validate(&text)
            .ok()?;
        Some(Self(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub trait Fetch: Send + Sync {
    fn fetch(&self) -> impl Future<Output = Result<JsonDocument, CollectError>> + Send;
}

impl<T: Fetch> Fetch for Arc<T> {
    fn fetch(&self) -> impl Future<Output = Result<JsonDocument, CollectError>> + Send {
        T::fetch(self)
    }
}

const TCP_KEEPALIVE: Duration = Duration::from_secs(30);
const HTTP1_ALPN: &[u8] = b"http/1.1";

#[derive(Clone, Debug)]
pub struct TransportConfig {
    pub provider: Provider,
    pub request_timeout: Duration,
    pub connect_timeout: Duration,
    pub response_header_timeout: Duration,
    pub idle_timeout: Duration,
    pub max_conns: usize,
    pub max_idle_conns: usize,
}

impl TransportConfig {
    fn validate(&self) -> Result<(), CollectError> {
        let timeouts = [
            self.request_timeout,
            self.connect_timeout,
            self.response_header_timeout,
            self.idle_timeout,
        ];
        if timeouts.iter().any(Duration::is_zero) {
            return Err(configuration("provider HTTP timeouts must be positive"));
        }
        if self.max_conns == 0 {
            return Err(configuration(
                "provider HTTP max connections must be at least 1",
            ));
        }
        if self.max_idle_conns == 0 || self.max_idle_conns > self.max_conns {
            return Err(configuration(
                "provider HTTP idle connection cap is invalid",
            ));
        }
        Ok(())
    }
}

pub struct JsonRequest<'a> {
    pub action: &'a str,
    pub url: Url,
    pub headers: HeaderMap,
    pub secrets: &'a [&'a str],
    pub max_body: u64,
}

pub struct ProviderHttpClient {
    http: reqwest::Client,
    permits: Semaphore,
    metrics: httpclientmetrics::Client,
    provider: Provider,
    request_timeout: Duration,
    header_timeout: Duration,
}

impl ProviderHttpClient {
    pub fn new(config: &TransportConfig) -> Result<Self, CollectError> {
        config.validate()?;
        Self::with_tls(config, tls_config()?)
    }

    fn with_tls(
        config: &TransportConfig,
        mut tls: rustls::ClientConfig,
    ) -> Result<Self, CollectError> {
        tls.alpn_protocols = vec![HTTP1_ALPN.to_vec()];
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(config.connect_timeout)
            .pool_idle_timeout(config.idle_timeout)
            .pool_max_idle_per_host(config.max_idle_conns)
            .tcp_keepalive(TCP_KEEPALIVE)
            .build()
            .map_err(|error| configuration(&format!("build provider HTTP client: {error}")))?;
        Ok(Self {
            http,
            permits: Semaphore::new(config.max_conns),
            metrics: httpclientmetrics::Client::instrument(config.provider.as_str()),
            provider: config.provider,
            request_timeout: config.request_timeout,
            header_timeout: config.response_header_timeout,
        })
    }

    pub async fn get_json(&self, request: JsonRequest<'_>) -> Result<JsonDocument, CollectError> {
        let action = request.action;
        let secrets = request.secrets;
        let outcome = tokio::time::timeout(self.request_timeout, self.exchange(&request))
            .await
            .unwrap_or_else(|elapsed| Err(transport_error(action, &elapsed)));
        outcome.map_err(|error| error.redacted(|text| status::redact_request_text(text, secrets)))
    }

    async fn exchange(&self, request: &JsonRequest<'_>) -> Result<JsonDocument, CollectError> {
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| configuration("provider HTTP connection permits are closed"))?;
        let response = self.send(request).await?;
        response::read_json(response, self.provider, request.max_body).await
    }

    async fn send(
        &self,
        request: &JsonRequest<'_>,
    ) -> Result<http::Response<reqwest::Body>, CollectError> {
        let pending = self
            .http
            .get(request.url.clone())
            .headers(request.headers.clone())
            .send();
        let headers = async {
            match tokio::time::timeout(self.header_timeout, pending).await {
                Ok(Ok(response)) => Ok(http::Response::from(response)),
                Ok(Err(error)) => Err(transport_error(request.action, &error)),
                Err(elapsed) => Err(transport_error(request.action, &elapsed)),
            }
        };
        self.metrics.send(&Method::GET, headers).await
    }
}

fn tls_config() -> Result<rustls::ClientConfig, CollectError> {
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .and_then(BuilderVerifierExt::with_platform_verifier)
        .map(rustls::ConfigBuilder::<rustls::ClientConfig, rustls::client::WantsClientCert>::with_no_client_auth)
        .map_err(|error| configuration(&format!("load provider TLS trust roots: {error}")))
}

pub fn configuration(message: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::Configuration,
        FailureClass::Configuration,
        message,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transport {
    Timeout,
    Transient,
    Unclassified,
}

fn transport_error(action: &str, error: &(dyn StdError + 'static)) -> CollectError {
    let message = format!("{action}: {}", collecterr::chain_text(error));
    match transport_class(error) {
        Transport::Timeout => CollectError::new(
            CollectionErrorCode::CollectionTimeout,
            FailureClass::Timeout,
            message,
        ),
        Transport::Transient => CollectError::new(
            CollectionErrorCode::CollectionFailed,
            FailureClass::Transient,
            message,
        ),
        Transport::Unclassified => CollectError::unclassified(message),
    }
}

fn transport_class(error: &(dyn StdError + 'static)) -> Transport {
    let mut tls = false;
    let mut incomplete_body = false;
    let mut connect = false;
    let mut denied = false;
    for link in collecterr::chain(error) {
        if timed_out(link) {
            return Transport::Timeout;
        }
        tls |= tls_failure(link);
        incomplete_body |= incomplete(link);
        connect |= link
            .downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_connect);
        denied |= permission_denied(link);
    }
    if tls {
        return Transport::Unclassified;
    }
    if collecterr::is_transient(error) || incomplete_body || (connect && !denied) {
        return Transport::Transient;
    }
    Transport::Unclassified
}

fn io_error<'a>(link: &'a (dyn StdError + 'static)) -> Option<&'a io::Error> {
    link.downcast_ref::<io::Error>()
}

fn timed_out(link: &(dyn StdError + 'static)) -> bool {
    link.is::<tokio::time::error::Elapsed>()
        || link
            .downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_timeout)
        || io_error(link).is_some_and(|io| io.kind() == io::ErrorKind::TimedOut)
}

fn tls_failure(link: &(dyn StdError + 'static)) -> bool {
    link.is::<rustls::Error>()
}

fn incomplete(link: &(dyn StdError + 'static)) -> bool {
    link.downcast_ref::<hyper::Error>()
        .is_some_and(hyper::Error::is_incomplete_message)
}

fn permission_denied(link: &(dyn StdError + 'static)) -> bool {
    io_error(link).is_some_and(|io| io.kind() == io::ErrorKind::PermissionDenied)
}
