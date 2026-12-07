use std::fmt;

use super::super::streams::Status;
use super::super::{Error, Org, Stream, official};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    LiveStreams,
    UpcomingStreams,
}

impl Operation {
    pub(in crate::holodex) const fn of(status: Status) -> Self {
        match status {
            Status::Live => Self::LiveStreams,
            Status::Upcoming { .. } => Self::UpcomingStreams,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::LiveStreams => "live_streams",
            Self::UpcomingStreams => "upcoming_streams",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OrgFailure {
    #[error("get streams by org ({org})")]
    Request {
        org: Org,
        #[source]
        source: Error,
    },
    #[error("holodex org fetch panicked ({org})")]
    Panicked { org: Org },
}

impl OrgFailure {
    pub(super) fn new(org: Org, source: Option<Error>) -> Self {
        let failure = match source {
            Some(source) => Self::Request { org, source },
            None => Self::Panicked { org },
        };
        tracing::warn!(org = %org, error = %crate::failure::render(&failure), "Failed to get streams for org");
        failure
    }

    pub const fn org(&self) -> Org {
        match self {
            Self::Request { org, .. } | Self::Panicked { org } => *org,
        }
    }
}

#[derive(Debug)]
pub enum StreamsError {
    Partial {
        operation: Operation,
        streams: Vec<Stream>,
        failures: Vec<OrgFailure>,
    },
    Failed {
        operation: Operation,
        failures: Vec<OrgFailure>,
        fallback: Option<official::Error>,
    },
}

impl StreamsError {
    pub fn failures(&self) -> &[OrgFailure] {
        match self {
            Self::Partial { failures, .. } | Self::Failed { failures, .. } => failures,
        }
    }

    pub fn failed_orgs(&self) -> Vec<Org> {
        self.failures().iter().map(OrgFailure::org).collect()
    }
}

impl fmt::Display for StreamsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Partial { operation, .. } => {
                let orgs: Vec<&str> = self.failed_orgs().into_iter().map(Org::name).collect();
                write!(
                    f,
                    "holodex {} partial result: failed orgs [{}]",
                    operation.label(),
                    orgs.join(" ")
                )
            }
            Self::Failed {
                operation,
                fallback: None,
                ..
            } => write!(f, "holodex {} primary failed", operation.label()),
            Self::Failed { operation, .. } => write!(
                f,
                "holodex {} primary failed; official schedule fallback failed",
                operation.label()
            ),
        }
    }
}

impl std::error::Error for StreamsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        if let Self::Failed {
            fallback: Some(fallback),
            ..
        } = self
        {
            return Some(fallback);
        }
        self.failures()
            .first()
            .map(|failure| failure as &(dyn std::error::Error + 'static))
    }
}
