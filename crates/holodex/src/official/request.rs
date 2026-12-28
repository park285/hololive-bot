use std::sync::Arc;
use std::time::Duration;

use hololive_shared::mediatype;
use hololive_shared::useragent::KAKAOTALK_ANDROID;
use http::StatusCode;
use http::header::{ACCEPT, CONTENT_TYPE, USER_AGENT};
use tokio::time::{Instant, timeout_at};

use super::metrics;
use super::{Error, Inner, Reason, Stream, decode};

const JSON: &str = "application/json";

fn sent(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::Timeout
    } else {
        Error::Transport(Arc::new(error))
    }
}

fn content_type(response: &reqwest::Response) -> Result<(), Error> {
    let header = response
        .headers()
        .get(CONTENT_TYPE)
        .map_or("", |value| value.to_str().unwrap_or_default());
    let media = mediatype::essence(header).ok_or(Error::MediaType)?;
    if media == JSON {
        Ok(())
    } else {
        Err(Error::ContentType(media))
    }
}

fn log_failure(error: &Error) {
    let reason = error.reason().into_str();
    if matches!(error, Error::NoValidRows { .. }) {
        tracing::warn!(reason, %error, "Official schedule API processing failed");
        return;
    }
    let status_code = error.status().map_or(0, |status| status.as_u16());
    tracing::warn!(reason, status_code, %error, "Official schedule API request failed");
}

impl Inner {
    pub(super) async fn fetch(&self) -> Result<Vec<Stream>, Error> {
        let started = Instant::now();
        let fetched = self.exchange().await;
        let elapsed = started.elapsed();
        match &fetched {
            Ok(streams) => {
                metrics::request("success", Reason::of_count(streams.len()), elapsed);
                metrics::succeeded();
            }
            Err(error) => {
                metrics::request("error", error.reason(), elapsed);
                log_failure(error);
            }
        }
        fetched
    }

    async fn exchange(&self) -> Result<Vec<Stream>, Error> {
        let deadline = Instant::now() + self.timeout;
        let pending = self
            .http
            .get(self.url.clone())
            .header(ACCEPT, JSON)
            .header(USER_AGENT, KAKAOTALK_ANDROID)
            .send();
        let response = timeout_at(deadline, pending)
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(sent)?;
        if response.status() != StatusCode::OK {
            return Err(Error::Status(response.status()));
        }
        content_type(&response)?;
        let body = self.body(response, deadline).await?;
        metrics::response_bytes(body.len());
        let (streams, rows) = decode::decode(&body, &self.roster);
        metrics::rows(rows);
        streams
    }

    async fn body(
        &self,
        response: reqwest::Response,
        deadline: Instant,
    ) -> Result<bytes::Bytes, Error> {
        let body = http::Response::from(response).into_body();
        match timeout_at(deadline, httputil::read_limited(body, self.max_body)).await {
            Ok(Ok(body)) => Ok(body),
            Ok(Err(error @ httputil::ReadError::TooLarge { .. })) => {
                Err(Error::Oversize(Arc::new(error)))
            }
            Ok(Err(httputil::ReadError::Body(error))) if error.is_timeout() => Err(Error::Timeout),
            Ok(Err(httputil::ReadError::Body(error))) => Err(Error::Read(Arc::new(error))),
            Err(_) => Err(Error::Timeout),
        }
    }
}

pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
pub(super) const MAX_IDLE_PER_HOST: usize = 16;
