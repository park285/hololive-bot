use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::httpserver::{Extra, Payload, Reply, Route};
use http::request::Parts;
use http::{HeaderMap, Method, Request, StatusCode, Version};
use http_body_util::{Either, Full, Limited};
use iris_client::webhook::{Admission, BoxError, Handler, Message, MessageAdmitter, PATH_WEBHOOK};
use tokio::sync::Notify;
use workercontract::{AdmissionResult, Counters};

use super::metrics::{WebhookMetrics, WebhookMetricsHandle};
use crate::bot::durability::{InboxMessage, InboxRepository, WebhookNonceStore, message_identity};
use crate::config::WebhookConfig;

const ADMIT_TIMEOUT: Duration = Duration::from_secs(30);

pub type AcceptFn = Arc<dyn Fn(&Message) -> bool + Send + Sync>;

pub struct DurableAdmitter {
    inbox: InboxRepository,
    wake: Arc<Notify>,
    accept: Option<AcceptFn>,
    totals: Arc<Counters>,
}

impl DurableAdmitter {
    pub fn new(
        inbox: InboxRepository,
        wake: Arc<Notify>,
        accept: Option<AcceptFn>,
        totals: Arc<Counters>,
    ) -> Self {
        Self {
            inbox,
            wake,
            accept,
            totals,
        }
    }

    async fn admit_inner(&self, message: &Message, body: &Bytes) -> Result<Admission, Failure> {
        if message.json.message_id.trim().is_empty() {
            return Err(Failure::new("admit webhook: message identity is missing"));
        }
        if body.is_empty() {
            return Err(Failure::new("admit webhook: raw body is missing"));
        }
        if self.accept.as_ref().is_some_and(|accept| !accept(message)) {
            self.totals.record_admission(AdmissionResult::Rejected);
            return Ok(Admission::Accepted);
        }
        let room_id = message.room.trim();
        let entry = InboxMessage {
            message_id: message_identity(&message.json.message_id),
            room_id: room_id.to_owned(),
            ordering_key: format!("room:{room_id}"),
            payload: std::str::from_utf8(body)
                .map_err(|_| Failure::new("admit webhook: body must be utf-8"))?
                .to_owned(),
        };
        match self.inbox.admit(&entry).await {
            Ok(result) => {
                self.totals.record_admission(result);
                if result == AdmissionResult::Accepted {
                    self.wake.notify_one();
                }
                Ok(match result {
                    AdmissionResult::Duplicate => Admission::AlreadyAdmitted,
                    _ => Admission::Accepted,
                })
            }
            Err(error) => {
                self.totals.record_admission(error.admission());
                Err(Failure::wrap("admit inbox message", error))
            }
        }
    }
}

impl MessageAdmitter for DurableAdmitter {
    async fn admit_message(&self, message: &Message, body: &Bytes) -> Result<Admission, BoxError> {
        self.admit_inner(message, body).await.map_err(|error| {
            tracing::error!(error = %error, "admit durable webhook failed");
            BoxError::from(error)
        })
    }
}

pub type WebhookHandler = Handler<DurableAdmitter, WebhookNonceStore>;

pub struct HandlerParams<'a> {
    pub token: &'a str,
    pub webhook: WebhookConfig,
    pub admitter: DurableAdmitter,
    pub nonce_store: WebhookNonceStore,
    pub metrics: &'a Arc<WebhookMetrics>,
}

pub fn build_handler(params: HandlerParams<'_>) -> Result<Arc<WebhookHandler>, Failure> {
    let limit = u64::try_from(params.webhook.max_body_bytes).unwrap_or(1 << 20);
    let mut builder = Handler::builder(params.admitter, params.nonce_store)
        .token(params.token)
        .metrics(WebhookMetricsHandle(Arc::clone(params.metrics)))
        .admit_timeout(ADMIT_TIMEOUT)
        .max_body_bytes(limit);
    if !params.webhook.dedup_timeout.is_zero() {
        builder = builder.nonce_timeout(params.webhook.dedup_timeout);
    }
    let handler = Arc::new(builder.build().context("build durable webhook handler")?);
    let source = Arc::clone(&handler);
    params
        .metrics
        .bind_signature_source(Arc::new(move || source.signature_version_diagnostics()));
    Ok(handler)
}

#[derive(Clone)]
struct RouteTarget {
    handler: Arc<WebhookHandler>,
    limit: u64,
    closing: Arc<AtomicBool>,
}

pub fn extra_route(
    handler: Arc<WebhookHandler>,
    max_body_bytes: usize,
    closing: Arc<AtomicBool>,
) -> Extra {
    let limit = u64::try_from(max_body_bytes)
        .unwrap_or(1 << 20)
        .saturating_add(1);
    let target = RouteTarget {
        handler,
        limit,
        closing,
    };
    Arc::new(move |parts: &Parts| {
        if parts.uri.path() != PATH_WEBHOOK {
            return None;
        }
        let head = RequestHead::from_parts(parts);
        let target = target.clone();
        Some(
            Route::new(Box::new(move |payload| {
                Box::pin(serve_webhook(target, head, payload))
            }))
            .with_body_limit(limit),
        )
    })
}

async fn serve_webhook(target: RouteTarget, head: RequestHead, payload: Payload) -> Reply {
    if target.closing.load(Ordering::Acquire) {
        return status_reply(StatusCode::SERVICE_UNAVAILABLE);
    }
    let request = head.into_request(payload_body(payload, target.limit));
    status_reply(target.handler.handle(request).await)
}

struct RequestHead {
    method: Method,
    uri: http::Uri,
    version: Version,
    headers: HeaderMap,
}

impl RequestHead {
    fn from_parts(parts: &Parts) -> Self {
        Self {
            method: parts.method.clone(),
            uri: parts.uri.clone(),
            version: parts.version,
            headers: parts.headers.clone(),
        }
    }

    fn into_request<B>(self, body: B) -> Request<B> {
        let mut request = Request::new(body);
        *request.method_mut() = self.method;
        *request.uri_mut() = self.uri;
        *request.version_mut() = self.version;
        *request.headers_mut() = self.headers;
        request
    }
}

type RouteBody = Either<Full<Bytes>, Limited<Full<Bytes>>>;

fn payload_body(payload: Payload, oversize_bytes: u64) -> RouteBody {
    match payload {
        Payload::Read(bytes) => Either::Left(Full::new(bytes)),
        Payload::TooLarge => {
            let oversize = usize::try_from(oversize_bytes).unwrap_or(1_048_577);
            Either::Left(Full::new(Bytes::from(vec![0_u8; oversize])))
        }
        Payload::Failed => Either::Right(Limited::new(Full::new(Bytes::from_static(b"xx")), 1)),
    }
}

fn status_reply(status: StatusCode) -> Reply {
    let mut reply = http::Response::new(Bytes::new());
    *reply.status_mut() = status;
    reply
}
