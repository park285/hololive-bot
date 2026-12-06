use std::fmt;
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

#[derive(Clone, Debug)]
pub enum Error {
    Transport(Cause),
    Timeout,
    Status(StatusCode),
    MediaType(&'static str),
    ContentType(String),
    Oversize(Cause),
    Read(Cause),
    Decode(Option<Cause>),
    Schema(String),
    NoValidRows { invalid_rows: usize },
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

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(_) => f.write_str("request official schedule API"),
            Self::Timeout => {
                f.write_str("request official schedule API: context deadline exceeded")
            }
            Self::Status(status) => {
                write!(
                    f,
                    "official schedule API returned status {}",
                    status.as_u16()
                )
            }
            Self::MediaType(message) => {
                write!(f, "parse official schedule content type: {message}")
            }
            Self::ContentType(media) => {
                write!(f, "unexpected official schedule content type: {media}")
            }
            Self::Oversize(_) | Self::Read(_) => f.write_str("read official schedule API response"),
            Self::Decode(_) => f.write_str("decode official schedule response: invalid JSON"),
            Self::Schema(message) => f.write_str(message),
            Self::NoValidRows { invalid_rows } => write!(
                f,
                "official schedule API returned no valid video rows (invalid rows: {invalid_rows})"
            ),
            Self::Abandoned => f.write_str("official schedule API load ended without a result"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(cause) | Self::Oversize(cause) | Self::Read(cause) => Some(&**cause),
            Self::Decode(cause) => cause.as_deref().map(|cause| cause as _),
            _ => None,
        }
    }
}
