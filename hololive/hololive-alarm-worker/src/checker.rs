use std::future::Future;
use std::sync::Arc;

use hololive_shared::postgres;
use thiserror::Error;
use time::OffsetDateTime;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use hololive_shared::rfc3339::Timestamp;

use crate::dispatch::payload::Stream;
use crate::ledger;

mod build;
mod dedup;
mod guardrail;
mod holodex;
mod metrics;
mod notifier;
mod policy;
mod recovery;
mod scan;
mod scheduler;
mod sessions;
mod targets;
mod tier;

#[cfg(test)]
mod testing;

pub use dedup::{DedupError, Hashes, NOTIFICATION_TTL};
pub use holodex::LiveSource;
pub use metrics::Metrics;
pub use policy::Policy;
pub use scheduler::{Checker, Parts, run};

const UPCOMING: &str = "upcoming";
const PAST: &str = "past";

fn is_upcoming(stream: &Stream) -> bool {
    stream.status == UPCOMING
}

fn is_past(stream: &Stream) -> bool {
    stream.status == PAST
}

fn channel_of(stream: &Stream) -> &str {
    if stream.channel_id.is_empty() {
        stream
            .channel
            .as_ref()
            .map_or("", |channel| channel.id.as_str())
    } else {
        &stream.channel_id
    }
}

fn ensure_scheduled(stream: &Stream, fallback: OffsetDateTime) -> Stream {
    let mut resolved = stream.clone();
    if stream.start_scheduled.is_some_and(|start| !start.is_zero()) {
        return resolved;
    }
    resolved.start_scheduled = match stream.start_actual.filter(|actual| !actual.is_zero()) {
        Some(actual) => Some(actual.utc()),
        None => Timestamp::new(dedup::minute(fallback)),
    };
    resolved
}

fn unique(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    values
        .into_iter()
        .filter(|value| !value.is_empty() && seen.insert(value.clone()))
        .collect()
}

#[derive(Clone, Copy, Debug)]
pub struct Clock(Option<(OffsetDateTime, tokio::time::Instant)>);

impl Clock {
    pub const fn system() -> Self {
        Self(None)
    }

    #[cfg(test)]
    fn paused(at: OffsetDateTime) -> Self {
        Self(Some((at, tokio::time::Instant::now())))
    }

    fn now(&self) -> OffsetDateTime {
        match self.0 {
            None => OffsetDateTime::now_utc(),
            Some((at, base)) => at + (tokio::time::Instant::now() - base),
        }
    }
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("{operation}: {source}")]
    Db {
        operation: &'static str,
        #[source]
        source: postgres::Error,
    },
    #[error("{operation}: {source}")]
    Ledger {
        operation: &'static str,
        #[source]
        source: ledger::Error,
    },
    #[error("publish queue batch: {0}")]
    Publish(#[source] Box<ledger::PublishError>),
    #[error("dedup: {0}")]
    Dedup(#[from] DedupError),
    #[error("fetch channels live status: {0}")]
    Holodex(#[source] hololive_shared::holodex::Error),
    #[error("fetch channels live status: deadline exceeded")]
    HolodexBudget,
    #[error("live alarm persistence: {field} {problem}")]
    Identity {
        field: &'static str,
        problem: &'static str,
    },
    #[error("publish queue batch: one or more deliveries were not accepted")]
    NotAccepted,
    #[error("alarm scheduler loop iteration timed out")]
    Timeout,
    #[error("send notifications: sent={sent} failed={failed}: {source}")]
    Send {
        sent: usize,
        failed: usize,
        #[source]
        source: Box<Self>,
    },
    #[error("{}", join_checker_errors(.0))]
    Joined(Vec<Self>),
}

fn join_checker_errors(errors: &[Error]) -> String {
    let texts: Vec<String> = errors.iter().map(ToString::to_string).collect();
    texts.join("\n")
}

impl Error {
    fn join(mut errors: Vec<Self>) -> Option<Self> {
        match errors.len() {
            0 => None,
            1 => errors.pop(),
            _ => Some(Self::Joined(errors)),
        }
    }
}

fn db(operation: &'static str) -> impl FnOnce(postgres::Error) -> Error {
    move |source| Error::Db { operation, source }
}

fn ledger_error(operation: &'static str) -> impl FnOnce(ledger::Error) -> Error {
    move |source| Error::Ledger { operation, source }
}

async fn concurrently<I, O, E, F, Fut>(limit: usize, inputs: Vec<I>, work: F) -> Result<Vec<O>, E>
where
    O: Send + 'static,
    E: Send + 'static,
    F: Fn(I) -> Fut,
    Fut: Future<Output = Result<O, E>> + Send + 'static,
{
    let permits = Arc::new(Semaphore::new(limit.max(1)));
    let mut tasks = JoinSet::new();
    let mut slots: Vec<Option<O>> = Vec::with_capacity(inputs.len());
    for (index, input) in inputs.into_iter().enumerate() {
        slots.push(None);
        let permits = Arc::clone(&permits);
        let task = work(input);
        tasks.spawn(async move {
            let _permit = permits.acquire_owned().await;
            (index, task.await)
        });
    }
    while let Some(joined) = tasks.join_next().await {
        let (index, outcome) =
            joined.unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()));
        slots[index] = Some(outcome?);
    }
    Ok(slots.into_iter().flatten().collect())
}
