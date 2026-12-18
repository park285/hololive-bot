use hololive_db::postgres;
use hololive_store::template::{self, Format, TemplateKey};
use hololive_store::{member, messagestrings};
use thiserror::Error;

use super::card;

#[derive(Debug, Error)]
pub enum Error {
    #[error("load alarm dispatch render data: {0}")]
    Query(#[source] postgres::Error),
    #[error("alarm dispatch message strings: {0}")]
    Strings(#[source] messagestrings::Error),
    #[error("alarm dispatch members: {0}")]
    Members(#[from] member::Error),
    #[error("render celebration: anniversary years must be positive, got {0}")]
    Anniversary(i64),
    #[error("alarm dispatch group is empty")]
    Empty,
    #[error("render kakao official alarm card: {0}")]
    Card(#[from] card::Error),
    #[error("{}", format_render(*key, *format, source))]
    Render {
        key: TemplateKey,
        format: Option<Format>,
        #[source]
        source: template::Error,
    },
}

fn format_render(key: TemplateKey, format: Option<Format>, source: &template::Error) -> String {
    match format {
        None => format!("render {key}: {source}"),
        Some(format) => format!("render {format} {key}: {source}"),
    }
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
