use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use hololive_db::postgres::Pool;
use hololive_shared::health::Health;
use hololive_valkey::Valkey;
use http::StatusCode;
use serde::Serialize;
use tokio::task::JoinSet;

use crate::httpserver::{Reply, Responder, json};

#[cfg(test)]
mod tests;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

type Dependencies = BTreeMap<&'static str, bool>;
type CheckFuture = Pin<Box<dyn Future<Output = bool> + Send>>;

#[derive(Clone)]
pub struct Check {
    name: &'static str,
    run: Arc<dyn Fn() -> CheckFuture + Send + Sync>,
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

pub fn postgres_check(pool: Pool) -> Check {
    Check::new("postgres", move || {
        let pool = pool.clone();
        async move { pool.ping().await.is_ok() }
    })
}

pub fn valkey_check(valkey: Valkey) -> Check {
    Check::new("valkey", move || {
        let valkey = valkey.clone();
        async move { valkey.ping().await.is_ok() }
    })
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Identity {
    Plane(&'static str),
    Runtime(&'static str),
}

#[derive(Clone)]
pub struct Probe {
    pub identity: Identity,
    pub checks: Vec<Check>,
}

#[derive(Serialize)]
struct Body {
    #[serde(skip_serializing_if = "Option::is_none")]
    dependencies: Option<Dependencies>,
    tasks: usize,
    #[serde(flatten)]
    identity: Identity,
    status: &'static str,
    uptime: String,
    version: String,
}

impl Probe {
    async fn evaluate(&self) -> (bool, Dependencies) {
        let mut tasks = JoinSet::new();
        for check in &self.checks {
            let name = check.name;
            let run = (check.run)();
            tasks.spawn(async move {
                let healthy = matches!(tokio::time::timeout(PROBE_TIMEOUT, run).await, Ok(true));
                (name, healthy)
            });
        }
        let mut ready = true;
        let mut dependencies = Dependencies::new();
        while let Some(joined) = tasks.join_next().await {
            if let Ok((name, healthy)) = joined {
                ready &= healthy;
                dependencies.insert(name, healthy);
            } else {
                ready = false;
            }
        }
        (ready, dependencies)
    }

    async fn reply(&self, health: &Health, detailed: bool) -> Reply {
        let (ready, dependencies) = self.evaluate().await;
        let snapshot = health.response();
        let (status, text) = if ready {
            (StatusCode::OK, "ready")
        } else {
            (StatusCode::SERVICE_UNAVAILABLE, "not_ready")
        };
        json(
            status,
            &Body {
                dependencies: detailed.then_some(dependencies),
                tasks: snapshot.tasks,
                identity: self.identity,
                status: text,
                uptime: snapshot.uptime,
                version: snapshot.version,
            },
        )
    }
}

pub fn responder(probe: Probe, health: Arc<Health>, detailed: bool) -> Responder {
    Arc::new(move || {
        let probe = probe.clone();
        let health = Arc::clone(&health);
        Box::pin(async move { probe.reply(&health, detailed).await })
    })
}
