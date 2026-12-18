use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hololive_collector_core::collecterr::CollectError;
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use hololive_shared::strictjson;
use http::Method;
use serde::{Deserialize, Serialize};

use super::PROTOCOL_VERSION;
use super::failure::{helper_status_error, protocol_mismatch};
use super::limiter::RateLimiter;
use super::rpc::Rpc;
use super::transport::{Exchange, Reading, UnixHttp};

const READY: &str = "READY";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub request_body_bytes: u64,
    pub response_body_bytes: u64,
    pub max_inflight: u16,
}

#[derive(Serialize)]
struct BootstrapRequest {
    protocol_version: i16,
    limits: Limits,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct BootstrapResponse {
    protocol_version: i16,
    state: String,
    request_body_bytes: u64,
    response_body_bytes: u64,
    max_inflight: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProofStatus {
    pub state: String,
    pub generation: String,
    pub expires_at: String,
    pub next_attempt_at: String,
    pub last_error: String,
    pub cleanup_error: String,
    pub bootstrap_attempts: u64,
    pub bootstrap_successes: u64,
    pub upstream_requests: u64,
    pub minted_total: u64,
    pub attached_total: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HealthResponse {
    pub protocol_version: i16,
    pub state: String,
    pub inflight: i64,
    pub max_inflight: i64,
    pub proof: Option<ProofStatus>,
}

impl HealthResponse {
    fn validate(&self, max_inflight: u16) -> Result<(), CollectError> {
        if self.protocol_version != PROTOCOL_VERSION || self.state != READY {
            return Err(protocol_mismatch(
                "youtube.js helper health state is invalid",
            ));
        }
        if self.max_inflight < 1 || self.inflight < 0 || self.inflight > self.max_inflight {
            return Err(protocol_mismatch(
                "youtube.js helper inflight bounds are invalid",
            ));
        }
        if self.max_inflight != i64::from(max_inflight) {
            return Err(protocol_mismatch(
                "youtube.js helper inflight limit mismatch",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct HelperSocket {
    control: UnixHttp,
    health: UnixHttp,
}

impl HelperSocket {
    pub fn new(
        socket: impl Into<PathBuf>,
        request_timeout: Duration,
        health_timeout: Duration,
    ) -> Self {
        let socket = socket.into();
        Self {
            control: UnixHttp::new(socket.clone(), request_timeout),
            health: UnixHttp::new(socket, health_timeout),
        }
    }

    pub fn rpc(&self, limiter: Option<Arc<RateLimiter>>, response_body_limit: u64) -> Rpc {
        Rpc::new(self.control.clone(), limiter, response_body_limit)
    }

    pub async fn bootstrap(&self, limits: Limits) -> Result<(), CollectError> {
        let body = serde_json::to_vec(&BootstrapRequest {
            protocol_version: PROTOCOL_VERSION,
            limits,
        })
        .expect("bootstrap request encodes");
        let exchange = Exchange {
            method: Method::POST,
            path: "/v1/bootstrap",
            body: Some(body),
            reading: Reading::Control,
        };
        let reply = self.control.exchange(exchange, || ()).await?;
        let status = reply.status.as_u16();
        if status != 200 {
            return Err(bootstrap_status_error(status, &reply.body));
        }
        let response: BootstrapResponse = strictjson::decode(&reply.body).map_err(|error| {
            protocol_mismatch(format!("decode youtube.js helper bootstrap: {error}"))
        })?;
        if response.protocol_version != PROTOCOL_VERSION || response.state != READY {
            return Err(protocol_mismatch(
                "youtube.js helper bootstrap state is invalid",
            ));
        }
        let granted = Limits {
            request_body_bytes: response.request_body_bytes,
            response_body_bytes: response.response_body_bytes,
            max_inflight: response.max_inflight,
        };
        if granted != limits {
            return Err(protocol_mismatch(
                "youtube.js helper bootstrap limits mismatch",
            ));
        }
        Ok(())
    }

    pub async fn health(&self, max_inflight: u16) -> Result<HealthResponse, CollectError> {
        let response = self.read_health().await?;
        response.validate(max_inflight)?;
        Ok(response)
    }

    pub(super) async fn read_health(&self) -> Result<HealthResponse, CollectError> {
        let exchange = Exchange {
            method: Method::GET,
            path: "/health",
            body: None,
            reading: Reading::Control,
        };
        let reply = self.health.exchange(exchange, || ()).await?;
        if reply.status.as_u16() != 200 {
            return Err(protocol_mismatch("youtube.js helper is not ready"));
        }
        let response: HealthResponse = strictjson::decode(&reply.body).map_err(|error| {
            protocol_mismatch(format!("decode youtube.js helper health: {error}"))
        })?;
        Ok(response)
    }
}

fn bootstrap_status_error(status: u16, body: &[u8]) -> CollectError {
    let failure = helper_status_error(status, body).error;
    if failure.code() == CollectionErrorCode::HelperProtocolMismatch {
        return failure;
    }
    CollectError::new(
        CollectionErrorCode::HelperProtocolMismatch,
        FailureClass::Protocol,
        format!("youtube.js helper bootstrap status {status}: {failure}"),
    )
}

#[cfg(test)]
mod tests;
