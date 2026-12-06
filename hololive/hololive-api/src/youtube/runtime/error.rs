use std::error::Error as StdError;
use std::fmt;

use hololive_shared::contracts::sourceobservation::Status;
use hololive_shared::panicguard::Recovered;
use hololive_shared::postgres;
use hololive_shared::runtimepolicy::POSTGRES_RUNTIME_ROLE_USER;

use super::config::Invalid;
use crate::youtube::{sourceobservation, targetprojection};

#[derive(Debug)]
pub enum Fault {
    Source {
        action: &'static str,
        source: sourceobservation::Error,
    },
    Projection {
        action: &'static str,
        source: targetprojection::Error,
    },
    Query {
        action: &'static str,
        source: postgres::Error,
    },
    NoCurrentProjection,
    Stopping,
    SlotTimeout,
    Deadline,
    RetryStatus {
        observation_id: i64,
        status: Status,
    },
    Retry {
        observation_id: i64,
        source: Box<Self>,
    },
    DeadLetter {
        observation_id: i64,
        source: Box<Self>,
    },
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source { action, .. }
            | Self::Projection { action, .. }
            | Self::Query { action, .. } => f.write_str(action),
            Self::NoCurrentProjection => {
                f.write_str("observe collection targets: no current valid projection")
            }
            Self::Stopping => f.write_str("projection retention budget: context canceled"),
            Self::SlotTimeout => f.write_str("acquire DB slot: deadline exceeded"),
            Self::Deadline => f.write_str("youtube plane transaction deadline exceeded"),
            Self::RetryStatus {
                observation_id,
                status,
            } => {
                let status = serde_json::to_string(status).map_err(|_| fmt::Error)?;
                write!(
                    f,
                    "retry observation {observation_id}: invalid status {status}"
                )
            }
            Self::Retry { observation_id, .. } => write!(f, "retry observation {observation_id}"),
            Self::DeadLetter { observation_id, .. } => {
                write!(f, "dead letter observation {observation_id}")
            }
        }
    }
}

impl StdError for Fault {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Source { source, .. } => Some(source),
            Self::Projection { source, .. } => Some(source),
            Self::Query { source, .. } => Some(source),
            Self::Retry { source, .. } | Self::DeadLetter { source, .. } => Some(source.as_ref()),
            Self::NoCurrentProjection
            | Self::Stopping
            | Self::SlotTimeout
            | Self::Deadline
            | Self::RetryStatus { .. } => None,
        }
    }
}

pub(super) trait Wrap {
    fn wrap(self, action: &'static str) -> Fault;
}

impl Wrap for sourceobservation::Error {
    fn wrap(self, action: &'static str) -> Fault {
        Fault::Source {
            action,
            source: self,
        }
    }
}

impl Wrap for targetprojection::Error {
    fn wrap(self, action: &'static str) -> Fault {
        Fault::Projection {
            action,
            source: self,
        }
    }
}

impl Wrap for Fault {
    fn wrap(self, _action: &'static str) -> Fault {
        self
    }
}

fn chain<'a>(
    error: &'a (dyn StdError + 'static),
) -> impl Iterator<Item = &'a (dyn StdError + 'static)> {
    std::iter::successors(Some(error), |current: &&'a (dyn StdError + 'static)| {
        (*current).source()
    })
}

pub(super) fn claim_lost(error: &(dyn StdError + 'static)) -> bool {
    chain(error).any(|node| {
        node.downcast_ref::<sourceobservation::Error>()
            .is_some_and(sourceobservation::Error::is_claim_lost)
    })
}

pub(super) fn input_read(error: &(dyn StdError + 'static)) -> bool {
    chain(error).any(|node| {
        node.downcast_ref::<targetprojection::Error>()
            .is_some_and(targetprojection::Error::is_input_read)
    })
}

pub(super) fn timed_out(error: &(dyn StdError + 'static)) -> bool {
    chain(error).any(|node| {
        matches!(
            node.downcast_ref::<Fault>(),
            Some(Fault::SlotTimeout | Fault::Deadline)
        ) || matches!(
            node.downcast_ref::<postgres::Error>(),
            Some(postgres::Error::DeadlineExceeded | postgres::Error::AcquireTimeout)
        )
    })
}

pub(super) fn retryable(error: &(dyn StdError + 'static)) -> bool {
    chain(error)
        .find_map(|node| {
            if let Some(fault) = node.downcast_ref::<Fault>() {
                return matches!(
                    fault,
                    Fault::SlotTimeout | Fault::Deadline | Fault::Stopping
                )
                .then_some(true);
            }
            if let Some(sourceobservation::Error::LiveSessionConflict { .. }) = node.downcast_ref()
            {
                return Some(true);
            }
            node.downcast_ref::<postgres::Error>()
                .map(postgres_retryable)
        })
        .unwrap_or(false)
}

fn postgres_retryable(error: &postgres::Error) -> bool {
    match error {
        postgres::Error::Db(source) | postgres::Error::Connect(source) => {
            if let Some(code) = source.code() {
                return transient_sql_state(code.code());
            }
            source.is_closed()
                || matches!(error, postgres::Error::Connect(_))
                || StdError::source(source).is_some_and(<dyn StdError>::is::<std::io::Error>)
        }
        postgres::Error::Resolve(_)
        | postgres::Error::Dial(_)
        | postgres::Error::AcquireTimeout
        | postgres::Error::ConnectTimeout
        | postgres::Error::StartupPingTimeout
        | postgres::Error::Discarded
        | postgres::Error::DeadlineExceeded => true,
        postgres::Error::Config(_) | postgres::Error::PoolClosed => false,
    }
}

pub(in crate::youtube::runtime) fn transient_sql_state(code: &str) -> bool {
    code.starts_with("08")
        || matches!(
            code,
            "40001" | "40P01" | "55P03" | "53300" | "57014" | "57P01" | "57P02" | "57P03"
        )
}

#[derive(Debug)]
pub enum Error {
    Invalid(Invalid),
    Role,
    Refresher(targetprojection::Error),
    Prepare {
        step: &'static str,
        source: Fault,
    },
    Loop {
        action: &'static str,
        source: Fault,
    },
    Panicked {
        task: &'static str,
        source: Recovered,
    },
    Join(&'static str),
    Release {
        observation_id: i64,
        source: Fault,
    },
    Stopped(Vec<Self>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(_) | Self::Refresher(_) => f.write_str("build youtube plane"),
            Self::Role => write!(
                f,
                "build youtube plane: requires POSTGRES_USER={POSTGRES_RUNTIME_ROLE_USER}"
            ),
            Self::Prepare { step, .. } => write!(f, "build youtube plane: {step}"),
            Self::Loop { action, .. } => f.write_str(action),
            Self::Panicked { task, .. } => write!(f, "{task} panicked"),
            Self::Join(owner) => write!(f, "{owner} did not join"),
            Self::Release { observation_id, .. } => {
                write!(f, "release observation {observation_id}")
            }
            Self::Stopped(failures) => write!(
                f,
                "youtube plane stopped with {} failure(s)",
                failures.len()
            ),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Invalid(source) => Some(source),
            Self::Refresher(source) => Some(source),
            Self::Prepare { source, .. }
            | Self::Loop { source, .. }
            | Self::Release { source, .. } => Some(source),
            Self::Panicked { source, .. } => Some(source),
            Self::Stopped(failures) => failures
                .first()
                .map(|first| first as &(dyn StdError + 'static)),
            Self::Role | Self::Join(_) => None,
        }
    }
}
