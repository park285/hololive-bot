use std::fmt;
use std::time::Duration;

use llm::gemini::endpoint::API_KEY_HEADER;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use serde::de::DeserializeOwned;

use crate::netguard;

pub mod adc;
mod errors;
#[cfg(any(test, feature = "test-support"))]
pub mod fixture;
mod key;
mod request;
mod response;
mod settings;
#[cfg(test)]
mod tests;

pub use errors::{Cause, Error, StatusError, Transport};
pub use key::{ApiKey, KeyError, load_api_key};
pub use request::{Content, Input, Question, Request, Resolution};
pub use response::{Answer, Feedback, Outcome, Response, Usage};
pub use settings::Settings;

pub const MODEL: &str = "gemini-decision-2";

const API_HOST: &str = "generativelanguage.googleapis.com";
const DECISIONS_PATH: &str = "/v1beta/decisions";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_BYTES: u64 = 64 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub base_url: String,
    pub timeout: Duration,
}

#[derive(Clone)]
pub struct Client {
    http: netguard::Client,
    key: ApiKey,
    url: String,
    timeout: Duration,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

pub fn policy() -> netguard::Policy {
    netguard::Policy {
        hosts: vec![API_HOST.to_owned()],
        schemes: vec!["https".to_owned()],
        ports: vec![443],
        lookup_timeout: Some(CONNECT_TIMEOUT),
        ..netguard::Policy::default()
    }
}

impl Client {
    pub fn new(key: ApiKey) -> Result<Self, Error> {
        let endpoint = Endpoint {
            base_url: format!("https://{API_HOST}"),
            timeout: REQUEST_TIMEOUT,
        };
        Self::with_endpoint(key, &endpoint, policy())
    }

    pub fn with_endpoint(
        key: ApiKey,
        endpoint: &Endpoint,
        policy: netguard::Policy,
    ) -> Result<Self, Error> {
        let http = netguard::Client::new(netguard::Options {
            policy,
            redirects: netguard::Redirects::Stop,
            timeout: REQUEST_TIMEOUT,
            connect_timeout: CONNECT_TIMEOUT,
        })
        .map_err(|error| Error::Build(Box::new(error)))?;
        Ok(Self {
            http,
            key,
            url: format!(
                "{}{DECISIONS_PATH}",
                endpoint.base_url.trim_end_matches('/')
            ),
            timeout: endpoint.timeout,
        })
    }

    pub async fn create<A, F>(&self, request: &Request) -> Result<Outcome<A, F>, Error>
    where
        A: DeserializeOwned + Default,
        F: DeserializeOwned + Default,
    {
        let body = request.encode().map_err(|_| Error::Encode)?;
        let response = self
            .http
            .request(reqwest::Method::POST, &self.url)
            .map_err(|_| Error::Transport(Transport::new(false, false)))?
            .timeout(self.timeout)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/json")
            .header(API_KEY_HEADER, self.key.header())
            .body(body)
            .send()
            .await
            .map_err(|error| Error::Transport(Transport::from_reqwest(&error)))?;
        let status = response.status().as_u16();
        if !matches!(status, 200 | 400) {
            return Err(errors::failure(status));
        }
        let raw = httputil::read_limited(reqwest::Body::from(response), MAX_RESPONSE_BYTES).await;
        if status == 400 {
            return Err(errors::bad_request(&raw.unwrap_or_default()));
        }
        let raw = raw.map_err(|error| match error {
            httputil::ReadError::TooLarge { .. } => Error::ResponseTooLarge,
            httputil::ReadError::Body(error) => Error::Read(Transport::from_reqwest(&error)),
        })?;
        serde_json::from_slice(&raw).map_err(|_| Error::InvalidResponse)
    }

    pub async fn decide(&self, request: &Request) -> Result<Response, Error> {
        let response: Response = self.create(request).await.map_err(|error| match error {
            Error::Transport(transport) if transport.unavailable() => {
                Error::Unavailable(Cause::Transport(transport))
            }
            other => other,
        })?;
        if response.prompt_feedback.blocked() {
            return Err(Error::Blocked(None));
        }
        Ok(response)
    }
}
