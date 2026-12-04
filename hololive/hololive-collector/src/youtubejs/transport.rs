use std::error::Error as StdError;
use std::path::PathBuf;
use std::time::Duration;

use bytes::Bytes;
use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use http::header::{CONTENT_TYPE, HOST};
use http::{Method, Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;

use super::failure::protocol_mismatch;
use crate::collecterr::{self, CollectError};
use crate::providerhttp::allowed_json;

const CONTROL_BODY_LIMIT: u64 = 8 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reading {
    Rpc { success_limit: u64 },
    Control,
}

impl Reading {
    const fn limit(self, status: StatusCode) -> u64 {
        match self {
            Self::Rpc { success_limit } if status.as_u16() == 200 => success_limit,
            Self::Rpc { .. } | Self::Control => CONTROL_BODY_LIMIT,
        }
    }

    fn content_type_error(self) -> CollectError {
        protocol_mismatch(match self {
            Self::Rpc { .. } => "youtube.js helper response content type is not application/json",
            Self::Control => "youtube.js helper control content type is invalid",
        })
    }

    fn too_large(self, status: StatusCode) -> CollectError {
        let resource = |message: &str| {
            CollectError::new(
                CollectionErrorCode::ResponseTooLarge,
                FailureClass::ResourceLimit,
                message,
            )
        };
        match self {
            Self::Rpc { .. } if status.as_u16() == 200 => {
                resource("youtube.js helper success response exceeds body limit")
            }
            Self::Rpc { .. } => {
                protocol_mismatch("youtube.js helper error response exceeds body limit")
            }
            Self::Control => resource("youtube.js helper control response exceeds body limit"),
        }
    }
}

#[derive(Debug)]
pub(super) struct Reply {
    pub status: StatusCode,
    pub body: Bytes,
}

#[derive(Debug)]
pub(super) struct Exchange<'a> {
    pub method: Method,
    pub path: &'a str,
    pub body: Option<Vec<u8>>,
    pub reading: Reading,
}

#[derive(Clone, Debug)]
pub(super) struct UnixHttp {
    socket: PathBuf,
    timeout: Duration,
}

impl UnixHttp {
    pub(super) const fn new(socket: PathBuf, timeout: Duration) -> Self {
        Self { socket, timeout }
    }

    pub(super) async fn exchange(
        &self,
        exchange: Exchange<'_>,
        sent: impl FnOnce() + Send,
    ) -> Result<Reply, CollectError> {
        tokio::time::timeout(self.timeout, self.call(exchange, sent))
            .await
            .unwrap_or_else(|_| {
                Err(CollectError::new(
                    CollectionErrorCode::CollectionTimeout,
                    FailureClass::Timeout,
                    format!("youtube.js helper: request exceeded {:?}", self.timeout),
                ))
            })
    }

    async fn call(
        &self,
        exchange: Exchange<'_>,
        sent: impl FnOnce() + Send,
    ) -> Result<Reply, CollectError> {
        let stream = UnixStream::connect(&self.socket)
            .await
            .map_err(|error| transport("youtube.js helper", &error))?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|error| transport("youtube.js helper", &error))?;
        sent();
        let reading = exchange.reading;
        let request = request(exchange)?;
        let reply = async {
            let response = sender
                .send_request(request)
                .await
                .map_err(|error| transport("youtube.js helper", &error))?;
            read(response, reading).await
        };
        tokio::select! {
            reply = reply => reply,
            Err(error) = connection => Err(transport("youtube.js helper", &error)),
        }
    }
}

fn request(exchange: Exchange<'_>) -> Result<Request<Full<Bytes>>, CollectError> {
    let builder = Request::builder()
        .method(exchange.method)
        .uri(exchange.path)
        .header(HOST, "youtubejs");
    let builder = if exchange.body.is_some() {
        builder.header(CONTENT_TYPE, "application/json")
    } else {
        builder
    };
    builder
        .body(Full::new(Bytes::from(exchange.body.unwrap_or_default())))
        .map_err(|error| {
            CollectError::wrap(
                CollectionErrorCode::CollectionFailed,
                FailureClass::Protocol,
                error,
            )
        })
}

async fn read(response: Response<Incoming>, reading: Reading) -> Result<Reply, CollectError> {
    let (parts, body) = response.into_parts();
    let content_type = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    if !content_type.is_some_and(allowed_json) {
        return Err(reading.content_type_error());
    }
    match httputil::read_limited(body, reading.limit(parts.status)).await {
        Ok(body) => Ok(Reply {
            status: parts.status,
            body,
        }),
        Err(httputil::ReadError::TooLarge { .. }) => Err(reading.too_large(parts.status)),
        Err(httputil::ReadError::Body(error)) => Err(transport("read youtube.js helper", &error)),
    }
}

fn transport(action: &str, error: &(dyn StdError + 'static)) -> CollectError {
    let message = format!("{action}: {}", collecterr::chain_text(error));
    let interrupted = collecterr::chain(error).any(|link| {
        link.downcast_ref::<hyper::Error>().is_some_and(|error| {
            error.is_incomplete_message() || error.is_closed() || error.is_canceled()
        })
    });
    if interrupted || collecterr::is_transient(error) {
        return CollectError::new(
            CollectionErrorCode::CollectionFailed,
            FailureClass::Transient,
            message,
        );
    }
    CollectError::unclassified(message)
}
