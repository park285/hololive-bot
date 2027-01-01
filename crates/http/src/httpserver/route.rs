use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::request::Parts;
use http_body_util::combinators::UnsyncBoxBody;
use httputil::ReadError;
use hyper::body::Body;

pub type Reply = http::Response<Bytes>;

pub type ReplyFuture = Pin<Box<dyn Future<Output = Reply> + Send>>;

pub type Responder = Arc<dyn Fn() -> ReplyFuture + Send + Sync>;

pub type ExpositionFuture = Pin<Box<dyn Future<Output = Vec<u8>> + Send>>;

pub type Exposition = Arc<dyn Fn() -> ExpositionFuture + Send + Sync>;

pub type Handler = Box<dyn FnOnce(Payload) -> ReplyFuture + Send>;

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

pub type StreamBody = UnsyncBoxBody<Bytes, BoxError>;

pub type StreamHandler = Box<dyn FnOnce(StreamBody) -> ReplyFuture + Send>;

pub type Extra = Arc<dyn Fn(&Parts) -> Option<Route> + Send + Sync>;

pub const MAX_BODY_BYTES: u64 = 1 << 20;

pub const BODY_READ_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    Read(Bytes),
    TooLarge,
    Failed,
}

impl Payload {
    pub async fn read<B: Body>(body: B, limit: u64) -> Self {
        match httputil::read_limited(body, limit).await {
            Ok(bytes) => Self::Read(bytes),
            Err(ReadError::TooLarge { .. }) => Self::TooLarge,
            Err(ReadError::Body(_)) => Self::Failed,
        }
    }
}

pub struct Route {
    pub(super) handling: Handling,
}

pub(super) enum Handling {
    Buffered { handler: Handler, body_limit: u64 },
    Streamed(StreamHandler),
}

impl Route {
    pub fn new(handler: Handler) -> Self {
        Self {
            handling: Handling::Buffered {
                handler,
                body_limit: MAX_BODY_BYTES,
            },
        }
    }

    pub fn streamed(handler: StreamHandler) -> Self {
        Self {
            handling: Handling::Streamed(handler),
        }
    }

    #[must_use]
    pub fn with_body_limit(self, body_limit: u64) -> Self {
        match self.handling {
            Handling::Buffered { handler, .. } => Self {
                handling: Handling::Buffered {
                    handler,
                    body_limit,
                },
            },
            streamed @ Handling::Streamed(_) => Self { handling: streamed },
        }
    }
}
