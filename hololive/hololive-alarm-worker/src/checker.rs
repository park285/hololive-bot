use std::fmt;
use std::future::Future;
use std::sync::Arc;

use hololive_shared::postgres;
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
mod publisher;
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

#[derive(Debug)]
pub enum Error {
    Db {
        operation: &'static str,
        source: postgres::Error,
    },
    Ledger {
        operation: &'static str,
        source: ledger::Error,
    },
    Publish(Box<ledger::PublishError>),
    Dedup(DedupError),
    Holodex(hololive_shared::holodex::Error),
    HolodexBudget,
    Identity {
        field: &'static str,
        problem: &'static str,
    },
    NotAccepted,
    Timeout,
    Send {
        sent: usize,
        failed: usize,
        source: Box<Self>,
    },
    Joined(Vec<Self>),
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

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Db { operation, source } => write!(f, "{operation}: {source}"),
            Self::Ledger { operation, source } => write!(f, "{operation}: {source}"),
            Self::Publish(error) => write!(f, "publish queue batch: {error}"),
            Self::Dedup(error) => write!(f, "dedup: {error}"),
            Self::Holodex(error) => write!(f, "fetch channels live status: {error}"),
            Self::HolodexBudget => f.write_str("fetch channels live status: deadline exceeded"),
            Self::Identity { field, problem } => {
                write!(f, "live alarm persistence: {field} {problem}")
            }
            Self::NotAccepted => {
                f.write_str("publish queue batch: one or more deliveries were not accepted")
            }
            Self::Timeout => f.write_str("alarm scheduler loop iteration timed out"),
            Self::Send {
                sent,
                failed,
                source,
            } => write!(
                f,
                "send notifications: sent={sent} failed={failed}: {source}"
            ),
            Self::Joined(errors) => {
                let mut separator = "";
                for error in errors {
                    write!(f, "{separator}{error}")?;
                    separator = "\n";
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Db { source, .. } => Some(source),
            Self::Ledger { source, .. } => Some(source),
            Self::Publish(error) => Some(error.as_ref()),
            Self::Dedup(error) => Some(error),
            Self::Holodex(error) => Some(error),
            Self::Send { source, .. } => Some(source.as_ref()),
            Self::Joined(errors) => errors.first().map(|error| error as _),
            Self::HolodexBudget | Self::Identity { .. } | Self::NotAccepted | Self::Timeout => None,
        }
    }
}

impl From<DedupError> for Error {
    fn from(error: DedupError) -> Self {
        Self::Dedup(error)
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
