use std::fmt;

use hololive_shared::template::{self, Format, TemplateKey};
use hololive_shared::{member, messagestrings, postgres};

#[derive(Debug)]
pub enum Error {
    Query(postgres::Error),
    Strings(messagestrings::Error),
    Members(member::Error),
    Anniversary(i64),
    Empty,
    Render {
        key: TemplateKey,
        format: Option<Format>,
        source: template::Error,
    },
}

impl Error {
    pub fn database(&self) -> Option<&postgres::Error> {
        match self {
            Self::Query(error)
            | Self::Strings(messagestrings::Error::Query(error))
            | Self::Members(member::Error::Query(error)) => Some(error),
            Self::Render {
                source: template::Error::Query(error),
                ..
            } => Some(error),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Query(error) => write!(f, "load alarm dispatch render data: {error}"),
            Self::Strings(error) => write!(f, "alarm dispatch message strings: {error}"),
            Self::Members(error) => write!(f, "alarm dispatch members: {error}"),
            Self::Anniversary(years) => write!(
                f,
                "render celebration: anniversary years must be positive, got {years}"
            ),
            Self::Empty => f.write_str("alarm dispatch group is empty"),
            Self::Render {
                key,
                format: None,
                source,
            } => write!(f, "render {key}: {source}"),
            Self::Render {
                key,
                format: Some(format),
                source,
            } => write!(f, "render {format} {key}: {source}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Query(error) => Some(error),
            Self::Render { source, .. } => Some(source),
            Self::Strings(error) => Some(error),
            Self::Members(error) => Some(error),
            Self::Anniversary(_) | Self::Empty => None,
        }
    }
}

impl From<member::Error> for Error {
    fn from(error: member::Error) -> Self {
        Self::Members(error)
    }
}
