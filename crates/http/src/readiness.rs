use std::collections::BTreeMap;
use std::time::Duration;

use bytes::Bytes;
use hololive_db::postgres::Pool;
use hololive_shared::health::Health;
use hololive_valkey::Valkey;
use http::StatusCode;
use http::header::{CONTENT_TYPE, HeaderValue};
use serde::Serialize;

use crate::httpserver::Reply;

#[cfg(test)]
mod tests;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const JSON: &str = "application/json; charset=utf-8";
const READY: &str = "ready";
const NOT_READY: &str = "not_ready";

pub type Dependencies = BTreeMap<&'static str, bool>;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Body<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<Dependencies>,
    pub tasks: usize,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub runtime: &'a str,
    pub status: &'static str,
    pub uptime: String,
    pub version: &'a str,
}

#[derive(Clone, Default)]
pub struct Probe {
    pub runtime: &'static str,
    pub postgres: Option<Pool>,
    pub valkey: Option<Valkey>,
}

impl Probe {
    pub async fn evaluate(&self) -> (bool, Dependencies) {
        let mut checked = Dependencies::new();
        if let Some(pool) = &self.postgres {
            let pinged = tokio::time::timeout(PROBE_TIMEOUT, pool.ping()).await;
            checked.insert("postgres", matches!(pinged, Ok(Ok(()))));
        }
        if let Some(valkey) = &self.valkey {
            let pinged = tokio::time::timeout(PROBE_TIMEOUT, valkey.ping()).await;
            checked.insert("valkey", matches!(pinged, Ok(Ok(()))));
        }
        (checked.values().all(|healthy| *healthy), checked)
    }

    pub async fn reply(&self, health: &Health, detailed: bool) -> Reply {
        let (ready, dependencies) = self.evaluate().await;
        let base = health.response();
        let body = Body {
            dependencies: detailed.then_some(dependencies),
            tasks: base.tasks,
            runtime: self.runtime,
            status: if ready { READY } else { NOT_READY },
            uptime: base.uptime,
            version: health.version(),
        };
        respond(&body, ready)
    }
}

pub fn respond(body: &Body<'_>, ready: bool) -> Reply {
    let mut reply = http::Response::new(Bytes::new());
    let Ok(encoded) = serde_json::to_vec(body) else {
        *reply.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
        return reply;
    };
    *reply.status_mut() = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    *reply.body_mut() = Bytes::from(encoded);
    reply
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(JSON));
    reply
}
