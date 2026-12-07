use std::sync::Arc;

use http::StatusCode;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    Matched,
    Empty,
    Context,
    Transport,
    Status,
    ContentType,
    Decode,
    Schema,
    Oversize,
    Unknown,
}

impl Reason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Matched => "matched",
            Self::Empty => "empty",
            Self::Context => "context",
            Self::Transport => "transport",
            Self::Status => "status",
            Self::ContentType => "content_type",
            Self::Decode => "decode",
            Self::Schema => "schema",
            Self::Oversize => "oversize",
            Self::Unknown => "unknown",
        }
    }

    pub(super) const fn of_count(count: usize) -> Self {
        if count > 0 {
            Self::Matched
        } else {
            Self::Empty
        }
    }
}

type Cause = Arc<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Debug, thiserror::Error)]
pub enum Error {
    #[error("request official schedule API")]
    Transport(#[source] Cause),
    #[error("request official schedule API: context deadline exceeded")]
    Timeout,
    #[error("official schedule API returned status {}", .0.as_u16())]
    Status(StatusCode),
    #[error("parse official schedule content type: {0}")]
    MediaType(&'static str),
    #[error("unexpected official schedule content type: {0}")]
    ContentType(String),
    #[error("read official schedule API response")]
    Oversize(#[source] Cause),
    #[error("read official schedule API response")]
    Read(#[source] Cause),
    #[error("decode official schedule response: invalid JSON")]
    Decode(#[source] Option<Cause>),
    #[error("{0}")]
    Schema(String),
    #[error("official schedule API returned no valid video rows (invalid rows: {invalid_rows})")]
    NoValidRows { invalid_rows: usize },
    #[error("official schedule API load ended without a result")]
    Abandoned,
}

impl Error {
    pub const fn reason(&self) -> Reason {
        match self {
            Self::Transport(_) | Self::Read(_) => Reason::Transport,
            Self::Timeout => Reason::Context,
            Self::Status(_) => Reason::Status,
            Self::MediaType(_) | Self::ContentType(_) => Reason::ContentType,
            Self::Oversize(_) => Reason::Oversize,
            Self::Decode(_) => Reason::Decode,
            Self::Schema(_) | Self::NoValidRows { .. } => Reason::Schema,
            Self::Abandoned => Reason::Unknown,
        }
    }

    pub const fn status(&self) -> Option<StatusCode> {
        match self {
            Self::Status(status) => Some(*status),
            _ => None,
        }
    }
}
