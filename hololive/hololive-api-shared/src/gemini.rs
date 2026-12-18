use std::fmt;
use std::time::Duration;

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
const MAX_RESPONSE_BYTES: usize = 64 << 10;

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
            .header("x-goog-api-key", self.key.expose())
            .body(body)
            .send()
            .await
            .map_err(|error| Error::Transport(Transport::from_reqwest(&error)))?;
        let status = response.status().as_u16();
        let raw = read_limited(response).await?;
        if status != 200 {
            return Err(errors::failure(status, &raw));
        }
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

async fn read_limited(mut response: reqwest::Response) -> Result<Vec<u8>, Error> {
    let mut raw = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| Error::Read(Transport::from_reqwest(&error)))?
    {
        if raw.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(Error::ResponseTooLarge);
        }
        raw.extend_from_slice(&chunk);
    }
    Ok(raw)
}
