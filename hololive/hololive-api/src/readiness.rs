use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use hololive_shared::health::Health;
use hololive_shared::httpserver::{Reply, Responder, json};
use hololive_shared::postgres::Pool;
use hololive_shared::valkey::Valkey;
use http::StatusCode;
use serde::Serialize;
use tokio::task::JoinSet;

#[cfg(test)]
mod tests;

pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

pub type CheckFuture = Pin<Box<dyn Future<Output = bool> + Send>>;
pub type CheckFn = Arc<dyn Fn() -> CheckFuture + Send + Sync>;

#[derive(Clone)]
pub struct Check {
    pub name: &'static str,
    pub run: CheckFn,
}

impl Check {
    pub fn new<F, Fut>(name: &'static str, check: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send + 'static,
    {
        Self {
            name,
            run: Arc::new(move || Box::pin(check())),
        }
    }
}

pub fn postgres_check(postgres: Option<Pool>) -> Check {
    Check::new("postgres", move || {
        let postgres = postgres.clone();
        async move {
            match postgres {
                Some(pool) => pool.ping().await.is_ok(),
                None => false,
            }
        }
    })
}

pub fn valkey_check(valkey: Option<Valkey>) -> Check {
    Check::new("valkey", move || {
        let valkey = valkey.clone();
        async move {
            match valkey {
                Some(client) => client.ping().await.is_ok(),
                None => false,
            }
        }
    })
}

#[derive(Clone)]
pub struct Probe {
    pub plane: &'static str,
    pub checks: Vec<Check>,
    pub timeout: Duration,
}

impl Probe {
    pub const fn new(plane: &'static str) -> Self {
        Self::with_checks(plane, Vec::new())
    }

    pub const fn with_checks(plane: &'static str, checks: Vec<Check>) -> Self {
        Self {
            plane,
            checks,
            timeout: DEFAULT_PROBE_TIMEOUT,
        }
    }

    pub async fn evaluate(&self) -> (bool, BTreeMap<String, bool>) {
        let mut results = BTreeMap::new();
        let mut tasks = JoinSet::new();
        let limit = self.timeout;
        for check in &self.checks {
            let name = check.name;
            let run = (check.run)();
            tasks.spawn(async move {
                let ok = matches!(tokio::time::timeout(limit, run).await, Ok(true));
                (name, ok)
            });
        }
        let mut ready = true;
        while let Some(joined) = tasks.join_next().await {
            if let Ok((name, ok)) = joined {
                ready &= ok;
                results.insert(name.to_owned(), ok);
            } else {
                ready = false;
            }
        }
        (ready, results)
    }

    pub async fn reply(&self, health: &Health, detailed: bool) -> Reply {
        let (ready, dependencies) = self.evaluate().await;
        let snapshot = health.response();
        let body = Body {
            dependencies: detailed.then_some(dependencies),
            goroutines: snapshot.goroutines,
            plane: self.plane,
            status: if ready { "ready" } else { "not_ready" },
            uptime: snapshot.uptime,
            version: &snapshot.version,
        };
        let status = if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        json(status, &body)
    }
}

pub fn responder(probe: Probe, health: Arc<Health>, detailed: bool) -> Responder {
    Arc::new(move || {
        let probe = probe.clone();
        let health = Arc::clone(&health);
        Box::pin(async move { probe.reply(&health, detailed).await })
    })
}

#[derive(Serialize)]
pub struct Body<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<BTreeMap<String, bool>>,
    pub goroutines: usize,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub plane: &'a str,
    pub status: &'static str,
    pub uptime: String,
    pub version: &'a str,
}
