use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use tokio::time::Instant;

use crate::gemini::adc::{AdcError, TokenSource};

mod error;
mod request;
mod stream;
#[cfg(test)]
mod tests;

pub use error::{ApiError, VertexError};
pub(super) use request::{Content, GenerationConfig, Part, Schema, ThinkingConfig};
pub(super) use stream::Response;

const API_VERSION: &str = "v1";
const GLOBAL_BASE_URL: &str = "https://aiplatform.googleapis.com/";
const MULTI_REGIONAL: [&str; 2] = ["us", "eu"];
pub const BASE_URL_ENV: &str = "GOOGLE_VERTEX_BASE_URL";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Usage {
    pub model: String,
    pub prompt: i32,
    pub tool_use_prompt: i32,
    pub thoughts: i32,
    pub output: i32,
}

impl Usage {
    pub(super) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

pub fn base_url(location: &str, override_url: Option<&str>) -> String {
    if let Some(url) = override_url.filter(|url| !url.is_empty()) {
        return url.to_owned();
    }
    if location == "global" {
        GLOBAL_BASE_URL.to_owned()
    } else if MULTI_REGIONAL.contains(&location) {
        format!("https://aiplatform.{location}.rep.googleapis.com/")
    } else {
        format!("https://{location}-aiplatform.googleapis.com/")
    }
}

#[derive(Clone)]
pub struct Vertex {
    http: reqwest::Client,
    tokens: Arc<TokenSource>,
    models_url: String,
}

impl fmt::Debug for Vertex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vertex")
            .field("models_url", &self.models_url)
            .finish_non_exhaustive()
    }
}

pub(super) struct Call<'a> {
    pub model: &'a str,
    pub contents: &'a [Content],
    pub config: &'a GenerationConfig,
    pub timeout: Option<Duration>,
    pub deadline: Option<Instant>,
}

impl Vertex {
    pub fn new(
        http: reqwest::Client,
        tokens: Arc<TokenSource>,
        (project, location): (&str, &str),
        base: &str,
    ) -> Self {
        Self {
            http,
            tokens,
            models_url: format!(
                "{}/{API_VERSION}/projects/{project}/locations/{location}/publishers/google/models/",
                base.trim_end_matches('/')
            ),
        }
    }

    pub(super) async fn generate(&self, call: &Call<'_>) -> (Result<Response, VertexError>, Usage) {
        let mut streamed = stream::Streamed::new(call.model);
        let mut token: Option<String> = None;
        loop {
            let hop = self.hop(call, token.as_deref(), &mut streamed).await;
            match hop {
                Err(error) => return (Err(error), streamed.spent()),
                Ok(()) => match streamed.continuation() {
                    Some(next) => token = Some(next),
                    None => break,
                },
            }
        }
        let spent = streamed.spent();
        (streamed.finish(), spent)
    }

    async fn hop(
        &self,
        call: &Call<'_>,
        token: Option<&str>,
        streamed: &mut stream::Streamed,
    ) -> Result<(), VertexError> {
        let now = Instant::now();
        let deadline = match (call.timeout.map(|timeout| now + timeout), call.deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let body = request::encode(call.contents, call.config, token);
        let read = self.send_and_read((call.model, body), deadline, streamed);
        let outcome = match deadline {
            Some(deadline) => tokio::time::timeout_at(deadline, read)
                .await
                .unwrap_or(Err(VertexError::Timeout)),
            None => read.await,
        };
        streamed.close_hop();
        outcome
    }

    async fn send_and_read(
        &self,
        (model, body): (&str, Vec<u8>),
        deadline: Option<Instant>,
        streamed: &mut stream::Streamed,
    ) -> Result<(), VertexError> {
        let token = self
            .tokens
            .token()
            .await
            .map_err(|error: AdcError| VertexError::Unreachable(Box::new(error)))?;
        let mut request = self
            .http
            .post(format!(
                "{}{model}:streamGenerateContent?alt=sse",
                self.models_url
            ))
            .header(
                AUTHORIZATION,
                token
                    .authorization()
                    .map_err(|error| VertexError::Unreachable(Box::new(error)))?,
            )
            .header(CONTENT_TYPE, "application/json")
            .body(body);
        if let Some(deadline) = deadline {
            let seconds = deadline
                .saturating_duration_since(Instant::now())
                .as_secs_f64()
                .ceil();
            if seconds > 0.0 {
                request = request.header("x-server-timeout", format!("{seconds:.0}"));
            }
        }
        let response = request.send().await.map_err(VertexError::from_reqwest)?;
        if !response.status().is_success() {
            return Err(VertexError::Api(error::read_api_error(response).await));
        }
        stream::read(response, streamed).await
    }
}
