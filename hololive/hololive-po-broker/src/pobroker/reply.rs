use std::convert::Infallible;
use std::mem;
use std::pin::Pin;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use hyper::body::{Body, Bytes, Frame, SizeHint};
use hyper::header::{
    CACHE_CONTROL, CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, HeaderValue, X_CONTENT_TYPE_OPTIONS,
};
use hyper::{Response, StatusCode};
use serde::Serialize;

use super::retirement::{Cause, RetireTrigger};
use super::worker::MAX_WORKER_FRAME;
use super::{
    broker::{Broker, ExitReason},
    limits::PROTOCOL_VERSION,
};

impl Broker {
    pub(super) fn worker_failure(&self, cause: Cause) -> Reply {
        let (status, code, reason) = match cause {
            Cause::Aborted => (
                StatusCode::GATEWAY_TIMEOUT,
                "worker_timeout",
                ExitReason::RequestAborted,
            ),
            Cause::Timeout => (
                StatusCode::GATEWAY_TIMEOUT,
                "worker_timeout",
                ExitReason::WorkerTimeout,
            ),
            Cause::Worker => (
                StatusCode::SERVICE_UNAVAILABLE,
                "worker_failed",
                ExitReason::WorkerFailed,
            ),
        };
        Reply::failure(status, code).then_retire(self.retire_after_response(reason))
    }

    pub(super) fn expired(&self) -> Reply {
        Reply::failure(StatusCode::CONFLICT, "expired")
            .then_retire(self.retire_after_response(ExitReason::LeaseExpired))
    }
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    protocol_version: i64,
    error: ErrorCode<'a>,
}

#[derive(Serialize)]
struct ErrorCode<'a> {
    code: &'a str,
}

pub(super) fn invalid_request() -> Reply {
    Reply::failure(StatusCode::BAD_REQUEST, "invalid_request")
}

pub(super) fn invalid_state() -> Reply {
    Reply::failure(StatusCode::CONFLICT, "invalid_state")
}

pub(super) fn worker_failed() -> Reply {
    Reply::failure(StatusCode::SERVICE_UNAVAILABLE, "worker_failed")
}

pub(super) fn worker_timeout() -> Reply {
    Reply::failure(StatusCode::GATEWAY_TIMEOUT, "worker_timeout")
}

pub(super) struct Reply {
    status: StatusCode,
    body: Bytes,
    retire: RetireTrigger,
    lost: RetireTrigger,
    close: bool,
}

impl Reply {
    pub(super) fn failure(status: StatusCode, code: &str) -> Self {
        let body = ErrorBody {
            protocol_version: PROTOCOL_VERSION,
            error: ErrorCode { code },
        };
        Self::encoded(status, serde_json::to_vec(&body).unwrap_or_default())
    }

    pub(super) fn success<T: Serialize>(body: &T) -> Option<Self> {
        serde_json::to_vec(body)
            .ok()
            .filter(|encoded| encoded.len() <= MAX_WORKER_FRAME)
            .map(|encoded| Self::encoded(StatusCode::OK, encoded))
    }

    fn encoded(status: StatusCode, body: Vec<u8>) -> Self {
        Self {
            status,
            body: Bytes::from(body),
            retire: RetireTrigger::disarmed(),
            lost: RetireTrigger::disarmed(),
            close: false,
        }
    }

    pub(super) fn then_retire(mut self, trigger: RetireTrigger) -> Self {
        self.retire = trigger;
        self
    }

    pub(super) fn retire_if_lost(mut self, trigger: RetireTrigger) -> Self {
        self.lost = trigger;
        self
    }

    pub(super) const fn closing(mut self) -> Self {
        self.close = true;
        self
    }

    pub(super) fn into_response(self, delivery: &Arc<Delivery>) -> Response<ReplyBody> {
        let length = self.body.len();
        let mut response = Response::new(ReplyBody {
            data: Some(self.body),
            length,
            _retire: self.retire,
            lost: self.lost,
            delivery: Arc::clone(delivery),
        });
        *response.status_mut() = self.status;
        let headers = response.headers_mut();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
        if self.close {
            headers.insert(CONNECTION, HeaderValue::from_static("close"));
        }
        response
    }
}

#[derive(Default)]
pub(super) struct Delivery {
    held: Mutex<Vec<RetireTrigger>>,
    #[cfg(test)]
    confirmations: AtomicUsize,
}

impl Delivery {
    pub(super) fn hold(&self, trigger: RetireTrigger) {
        if trigger.is_armed() {
            self.held
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(trigger);
        }
    }

    pub(super) fn confirm(&self) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        for mut trigger in held.drain(..) {
            trigger.disarm();
        }
        #[cfg(test)]
        self.confirmations.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(super) fn confirmations(&self) -> usize {
        self.confirmations.load(Ordering::Relaxed)
    }
}

pub struct ReplyBody {
    data: Option<Bytes>,
    length: usize,
    _retire: RetireTrigger,
    lost: RetireTrigger,
    delivery: Arc<Delivery>,
}

impl Body for ReplyBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let this = self.get_mut();
        let frame = this.data.take().map(|data| {
            let lost = mem::replace(&mut this.lost, RetireTrigger::disarmed());
            this.delivery.hold(lost);
            Ok(Frame::data(data))
        });
        Poll::Ready(frame)
    }

    fn is_end_stream(&self) -> bool {
        self.data.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.length as u64)
    }
}

#[cfg(test)]
mod tests;
