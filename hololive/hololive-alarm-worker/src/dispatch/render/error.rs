use std::fmt;

use hololive_shared::postgres;
use hololive_shared::template::{self, Format, TemplateKey};

#[derive(Debug)]
pub enum Error {
    Query(postgres::Error),
    MissingString(&'static str),
    Aliases(serde_json::Error),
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
            Self::Query(error) => Some(error),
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
            Self::MissingString(key) => write!(f, "message string misc/{key} is missing"),
            Self::Aliases(error) => write!(f, "decode member aliases: {error}"),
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
            Self::Aliases(error) => Some(error),
            Self::MissingString(_) | Self::Anniversary(_) | Self::Empty => None,
        }
    }
}
