use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::context::Ctx;
use super::limits::REQUEST_LIMIT;
use super::reply::{Reply, invalid_request, invalid_state, worker_failed, worker_timeout};
use super::request::{ActivateRequest, ChallengeRequest, MintRequest, SessionRequest};
use super::retirement::Cause;
use super::worker::{ExchangeError, Worker};
use super::{Broker, ExitReason, PROTOCOL_VERSION, State};

const PENDING_LEASE: Duration = Duration::from_secs(30);
const MAX_VALID_FOR_MS: i64 = 43_200_000;
const MAX_SNAPSHOT: usize = 60_000;
const MAX_VIDEO_ID: usize = 128;
const MAX_PO_TOKEN: usize = 8192;

#[derive(Serialize)]
struct Prepare<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    user_agent: &'a str,
}

#[derive(Serialize)]
struct Challenge<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    program: &'a str,
    global_name: &'a str,
    interpreter: &'a str,
}

#[derive(Serialize)]
struct Activate<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    integrity_token: &'a str,
}

#[derive(Serialize)]
struct Mint<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    video_id: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerPrepared {
    #[serde(rename = "type")]
    kind: String,
    prepared: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerSnapshot {
    #[serde(rename = "type")]
    kind: String,
    snapshot: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerReady {
    #[serde(rename = "type")]
    kind: String,
    ready: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerMint {
    #[serde(rename = "type")]
    kind: String,
    video_id: String,
    po_token: String,
}

#[derive(Serialize)]
struct SessionPrepared<'a> {
    protocol_version: i64,
    generation: &'a str,
    prepared: bool,
}

#[derive(Serialize)]
struct ChallengeSnapshot<'a> {
    protocol_version: i64,
    generation: &'a str,
    snapshot: &'a str,
}

#[derive(Serialize)]
struct ActivationReady<'a> {
    protocol_version: i64,
    generation: &'a str,
    ready: bool,
}

#[derive(Serialize)]
struct Minted<'a> {
    protocol_version: i64,
    generation: &'a str,
    video_id: &'a str,
    po_token: &'a str,
}

const fn valid_text(value: &str, limit: usize) -> bool {
    !value.is_empty() && value.len() <= limit
}

fn valid_token(token: &str) -> bool {
    let body = token.trim_end_matches('=');
    !body.is_empty()
        && token.len() - body.len() <= 2
        && body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

impl Broker {
    pub(super) async fn session(&self, ctx: &Ctx, request: &SessionRequest) -> Reply {
        if !valid_text(&request.user_agent, REQUEST_LIMIT) {
            return invalid_request();
        }
        let Some(worker) = self.reserve_session() else {
            return invalid_state();
        };
        let frame = Prepare {
            kind: "prepare",
            user_agent: &request.user_agent,
        };
        match worker
            .exchange::<_, WorkerPrepared>(ctx, Some(&frame))
            .await
        {
            Ok(result) if result.kind == "prepared" && result.prepared => {}
            Ok(_) => return self.worker_failure(Cause::Worker),
            Err(error) => return self.worker_failure(error.into()),
        }
        if let Some(reply) = self.after_exchange(ctx, &worker) {
            return reply;
        }
        {
            let mut shared = self.lock();
            if shared.retiring {
                drop(shared);
                return self.worker_failure(Cause::Worker);
            }
            self.set_lease(
                &mut shared,
                State::AwaitingChallenge,
                Instant::now() + PENDING_LEASE,
            );
        }
        self.deliver(&SessionPrepared {
            protocol_version: PROTOCOL_VERSION,
            generation: &self.inner.generation,
            prepared: true,
        })
    }

    fn reserve_session(&self) -> Option<Arc<Worker>> {
        let mut shared = self.lock();
        if shared.state != State::Idle || shared.used || shared.retiring {
            return None;
        }
        let worker = shared.worker.clone()?;
        shared.used = true;
        shared.state = State::Starting;
        Some(worker)
    }

    pub(super) async fn challenge(&self, ctx: &Ctx, request: &ChallengeRequest) -> Reply {
        if ![&request.program, &request.global_name, &request.interpreter]
            .into_iter()
            .all(|text| valid_text(text, REQUEST_LIMIT))
        {
            return invalid_request();
        }
        let worker = match self.pending_worker(State::AwaitingChallenge) {
            Ok(worker) => worker,
            Err(reply) => return reply,
        };
        let frame = Challenge {
            kind: "challenge",
            program: &request.program,
            global_name: &request.global_name,
            interpreter: &request.interpreter,
        };
        let snapshot = match worker
            .exchange::<_, WorkerSnapshot>(ctx, Some(&frame))
            .await
        {
            Err(ExchangeError::BeforeDispatch(_)) => return worker_timeout(),
            Ok(result)
                if result.kind == "snapshot" && valid_text(&result.snapshot, MAX_SNAPSHOT) =>
            {
                result.snapshot
            }
            Ok(_) => return self.worker_failure(Cause::Worker),
            Err(error) => return self.worker_failure(error.into()),
        };
        self.after_exchange(ctx, &worker)
            .or_else(|| self.advance_pending(State::AwaitingIntegrity, None))
            .unwrap_or_else(|| {
                self.deliver(&ChallengeSnapshot {
                    protocol_version: PROTOCOL_VERSION,
                    generation: &self.inner.generation,
                    snapshot: &snapshot,
                })
            })
    }

    pub(super) async fn activate(
        &self,
        ctx: &Ctx,
        request: &ActivateRequest,
        started: Instant,
    ) -> Reply {
        let lifetime = u64::try_from(request.valid_for_ms)
            .ok()
            .filter(|_| (1..=MAX_VALID_FOR_MS).contains(&request.valid_for_ms));
        let Some(lifetime) =
            lifetime.filter(|_| valid_text(&request.integrity_token, REQUEST_LIMIT))
        else {
            return invalid_request();
        };
        let worker = match self.pending_worker(State::AwaitingIntegrity) {
            Ok(worker) => worker,
            Err(reply) => return reply,
        };
        let frame = Activate {
            kind: "activate",
            integrity_token: &request.integrity_token,
        };
        match worker.exchange::<_, WorkerReady>(ctx, Some(&frame)).await {
            Ok(result) if result.kind == "ready" && result.ready => {}
            Ok(_) => return self.worker_failure(Cause::Worker),
            Err(error) => return self.worker_failure(error.into()),
        }
        let deadline = started + Duration::from_millis(lifetime);
        self.after_exchange(ctx, &worker)
            .or_else(|| (Instant::now() >= deadline).then(|| self.expired()))
            .or_else(|| self.advance_pending(State::Ready, Some(deadline)))
            .unwrap_or_else(|| {
                self.deliver(&ActivationReady {
                    protocol_version: PROTOCOL_VERSION,
                    generation: &self.inner.generation,
                    ready: true,
                })
            })
    }

    pub(super) async fn mint(&self, ctx: &Ctx, request: &MintRequest) -> Reply {
        if !valid_text(&request.video_id, MAX_VIDEO_ID) {
            return invalid_request();
        }
        let (state, expiry, worker) = {
            let shared = self.lock();
            (shared.state, shared.expires, shared.worker.clone())
        };
        let Some(worker) = worker.filter(|_| state == State::Ready) else {
            return invalid_state();
        };
        let unexpired = || expiry.is_some_and(|expiry| Instant::now() < expiry);
        if !unexpired() {
            return self.expired();
        }
        let frame = Mint {
            kind: "mint",
            video_id: &request.video_id,
        };
        let minted = match worker.exchange::<_, WorkerMint>(ctx, Some(&frame)).await {
            Err(ExchangeError::BeforeDispatch(_)) => return worker_timeout(),
            Err(error) => return self.worker_failure(error.into()),
            Ok(result) if valid_minted(&result, &request.video_id) => result,
            Ok(_) => return self.worker_failure(Cause::Worker),
        };
        if !unexpired() {
            return self.expired();
        }
        self.after_exchange(ctx, &worker).unwrap_or_else(|| {
            self.deliver(&Minted {
                protocol_version: PROTOCOL_VERSION,
                generation: &self.inner.generation,
                video_id: &request.video_id,
                po_token: &minted.po_token,
            })
        })
    }

    fn pending_worker(&self, expected: State) -> Result<Arc<Worker>, Reply> {
        let (state, worker, unexpired, retiring) = {
            let shared = self.lock();
            (
                shared.state,
                shared.worker.clone(),
                shared.unexpired(Instant::now()),
                shared.retiring,
            )
        };
        match worker {
            Some(worker) if state == expected && !retiring => {
                if unexpired {
                    Ok(worker)
                } else {
                    Err(self.expired())
                }
            }
            _ => Err(invalid_state()),
        }
    }

    fn after_exchange(&self, ctx: &Ctx, worker: &Worker) -> Option<Reply> {
        if let Some(error) = ctx.err() {
            return Some(self.worker_failure(error.into()));
        }
        worker
            .has_exited()
            .then(|| self.worker_failure(Cause::Worker))
    }

    fn advance_pending(&self, next: State, lease: Option<Instant>) -> Option<Reply> {
        let mut shared = self.lock();
        if shared.retiring || !shared.unexpired(Instant::now()) {
            drop(shared);
            return Some(self.expired());
        }
        match lease {
            Some(deadline) => self.set_lease(&mut shared, next, deadline),
            None => shared.state = next,
        }
        None
    }

    fn deliver<T: Serialize>(&self, body: &T) -> Reply {
        match Reply::success(body) {
            Some(reply) => reply.retire_if_lost(self.response_lost_trigger()),
            None => {
                worker_failed().then_retire(self.retire_after_response(ExitReason::ResponseFailed))
            }
        }
    }
}

fn valid_minted(result: &WorkerMint, video_id: &str) -> bool {
    result.kind == "minted"
        && result.video_id == video_id
        && valid_text(&result.po_token, MAX_PO_TOKEN)
        && valid_token(&result.po_token)
}
