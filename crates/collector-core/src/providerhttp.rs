#[cfg(test)]
mod tests;

mod response;
mod status;
mod transport;
mod url;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use hololive_model::contracts::sourceobservation::Provider;
use hololive_shared::httpclientmetrics;
use http::{HeaderMap, Method};
use reqwest::Url;
use tokio::sync::Semaphore;

use crate::collecterr::{CollectError, configuration};

pub use response::JsonDocument;
use transport::transport_error;
pub use url::BaseUrl;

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
        let tls = hololive_shared::tls::platform_client_config()
            .map_err(|error| configuration(format!("load provider TLS trust roots: {error}")))?;
        Self::with_tls(config, tls)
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
            .map_err(|error| configuration(format!("build provider HTTP client: {error}")))?;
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
        let outcome = tokio::time::timeout(self.request_timeout, self.exchange(request))
            .await
            .unwrap_or_else(|elapsed| Err(transport_error(action, &elapsed)));
        outcome.map_err(|error| error.redacted(|text| status::redact_request_text(text, secrets)))
    }

    async fn exchange(&self, request: JsonRequest<'_>) -> Result<JsonDocument, CollectError> {
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| configuration("provider HTTP connection permits are closed"))?;
        let pending = self.http.get(request.url).headers(request.headers).send();
        let headers = async {
            match tokio::time::timeout(self.header_timeout, pending).await {
                Ok(Ok(response)) => Ok(http::Response::from(response)),
                Ok(Err(error)) => Err(transport_error(request.action, &error)),
                Err(elapsed) => Err(transport_error(request.action, &elapsed)),
            }
        };
        let response = self.metrics.send(&Method::GET, headers).await?;
        response::read_json(response, self.provider, request.max_body).await
    }
}
