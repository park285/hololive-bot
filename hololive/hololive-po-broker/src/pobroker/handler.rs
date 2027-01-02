use std::error::Error;

use http_body_util::{BodyExt, Limited};
use hyper::body::Body as HttpBody;
use hyper::header::{CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, TRANSFER_ENCODING};
use hyper::http::request::Parts;
use hyper::{Method, Request, StatusCode};
use serde::Serialize;
use tokio::sync::SemaphorePermit;
use tokio::time::Instant;

use super::context::Ctx;
use super::limits::REQUEST_LIMIT;
use super::reply::{Reply, invalid_request, worker_failed, worker_timeout};
use super::request::{Body, Route};
use super::{Broker, ExitReason, PROTOCOL_VERSION, State};

const DISCARD_LIMIT: usize = 256 << 10;

#[derive(Serialize)]
struct Health<'a> {
    protocol_version: i64,
    generation: &'a str,
    state: State,
    revision: &'a str,
}

#[derive(Serialize)]
struct SessionClosed<'a> {
    protocol_version: i64,
    generation: &'a str,
    closed: bool,
}

impl Broker {
    pub(super) async fn handle<B>(&self, request: Request<B>, ctx: &Ctx, started: Instant) -> Reply
    where
        B: HttpBody,
        B::Error: Into<Box<dyn Error + Send + Sync>>,
    {
        let (parts, body) = request.into_parts();
        let mut incoming = (parts, Some(body));
        let reply = self.route(&mut incoming, ctx, started).await;
        let drained = match incoming.1 {
            Some(body) => discard(body, ctx).await,
            None => true,
        };
        if drained { reply } else { reply.closing() }
    }

    async fn route<B>(
        &self,
        (parts, unread): &mut (Parts, Option<B>),
        ctx: &Ctx,
        started: Instant,
    ) -> Reply
    where
        B: HttpBody,
        B::Error: Into<Box<dyn Error + Send + Sync>>,
    {
        let health = parts.method == Method::GET && parts.uri.path() == "/health";
        let Some(_slot) = self.admit(health) else {
            return Reply::failure(StatusCode::SERVICE_UNAVAILABLE, "busy");
        };
        if parts.uri.query().is_some_and(|query| !query.is_empty()) {
            return invalid_request();
        }
        if health {
            return self.health(&parts.headers);
        }
        let Some(route) = Route::find(&parts.method, parts.uri.path()) else {
            return invalid_request();
        };
        match read_body(&parts.headers, unread, ctx, route).await {
            Ok(body) => self.admitted(ctx, body, started).await,
            Err(reply) => reply,
        }
    }

    fn admit(&self, health: bool) -> Option<SemaphorePermit<'_>> {
        let slots = if health {
            &self.inner.health_admission
        } else {
            &self.inner.admission
        };
        slots.try_acquire().ok()
    }

    fn health(&self, headers: &HeaderMap) -> Reply {
        if content_length(headers).is_some_and(|length| length > 0)
            || headers.contains_key(TRANSFER_ENCODING)
        {
            return invalid_request();
        }
        let (state, retiring) = {
            let shared = self.lock();
            (shared.state, shared.retiring)
        };
        if retiring {
            return worker_failed();
        }
        Reply::success(&Health {
            protocol_version: PROTOCOL_VERSION,
            generation: &self.inner.generation,
            state,
            revision: &self.inner.revision,
        })
        .unwrap_or_else(worker_failed)
    }

    async fn admitted(&self, ctx: &Ctx, body: Body, started: Instant) -> Reply {
        let _serial = tokio::select! {
            biased;
            permit = self.inner.serial.acquire() => match permit {
                Ok(permit) => permit,
                Err(_) => return worker_failed(),
            },
            _ = ctx.done() => return worker_timeout(),
        };
        if let Some(reply) = self.validate_envelope(&body) {
            return reply;
        }
        if self.lock().retiring {
            return worker_failed();
        }
        if ctx.err().is_some() {
            return worker_timeout();
        }
        self.dispatch(ctx, body, started).await
    }

    fn validate_envelope(&self, body: &Body) -> Option<Reply> {
        let (version, generation) = body.envelope();
        if version != PROTOCOL_VERSION || generation.is_empty() {
            return Some(invalid_request());
        }
        (generation != self.inner.generation)
            .then(|| Reply::failure(StatusCode::CONFLICT, "generation_mismatch"))
    }

    pub(super) async fn dispatch(&self, ctx: &Ctx, body: Body, started: Instant) -> Reply {
        match body {
            Body::Close(_) => self.close_session(),
            Body::Session(request) => self.session(ctx, &request).await,
            Body::Challenge(request) => self.challenge(ctx, &request).await,
            Body::Activate(request) => self.activate(ctx, &request, started).await,
            Body::Mint(request) => self.mint(ctx, &request).await,
        }
    }

    fn close_session(&self) -> Reply {
        Reply::success(&SessionClosed {
            protocol_version: PROTOCOL_VERSION,
            generation: &self.inner.generation,
            closed: true,
        })
        .unwrap_or_else(worker_failed)
        .then_retire(self.retire_after_response(ExitReason::SessionClosed))
    }
}

fn content_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
}

async fn discard<B>(body: B, ctx: &Ctx) -> bool
where
    B: HttpBody,
    B::Error: Into<Box<dyn Error + Send + Sync>>,
{
    if body.is_end_stream() {
        return true;
    }
    tokio::select! {
        biased;
        drained = Limited::new(body, DISCARD_LIMIT).collect() => drained.is_ok(),
        _ = ctx.done() => false,
    }
}

async fn read_body<B>(
    headers: &HeaderMap,
    unread: &mut Option<B>,
    ctx: &Ctx,
    route: Route,
) -> Result<Body, Reply>
where
    B: HttpBody,
    B::Error: Into<Box<dyn Error + Send + Sync>>,
{
    let json = headers
        .get(CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes() == b"application/json");
    if !json || content_length(headers).is_some_and(|length| length > REQUEST_LIMIT as u64) {
        return Err(invalid_request());
    }
    let Some(body) = unread.take() else {
        return Err(invalid_request());
    };
    let collected = tokio::select! {
        biased;
        collected = Limited::new(body, REQUEST_LIMIT).collect() => {
            collected.ok().map(http_body_util::Collected::to_bytes)
        }
        _ = ctx.done() => None,
    };
    match collected
        .filter(|data| !data.is_empty())
        .and_then(|data| route.decode(&data))
    {
        Some(body) => Ok(body),
        None if ctx.err().is_some() => Err(worker_timeout().closing()),
        None => Err(invalid_request()),
    }
}
