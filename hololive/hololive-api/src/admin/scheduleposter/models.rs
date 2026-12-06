use std::fmt;

use tokio::time::Instant;

use super::check::CheckError;
use super::config::RowsConfig;
use super::extracted::{
    DecodeError, ExtractedRow, MatchItem, TranslatedRow, decode_items, decode_rows,
};
use super::requests;
use super::vertex::{Call, Content, GenerationConfig, Response, Usage, Vertex, VertexError};
use crate::scheduleposter::Image;

pub(super) const CHANGE_SERVICE_CODES: [i64; 6] = [400, 401, 403, 404, 429, 503];

#[derive(Debug)]
pub(super) enum StageError {
    Vertex {
        action: &'static str,
        source: VertexError,
    },
    NoCandidate {
        what: &'static str,
        reason: String,
    },
    Blocked {
        reason: String,
    },
    Decode {
        what: &'static str,
        source: DecodeError,
    },
    Check(CheckError),
}

impl StageError {
    pub(super) const fn vertex(&self) -> Option<&VertexError> {
        match self {
            Self::Vertex { source, .. } => Some(source),
            _ => None,
        }
    }

    pub(super) fn retryable(&self) -> bool {
        self.vertex().is_none_or(VertexError::retryable)
    }

    pub(super) const fn unsupported_zone(&self) -> bool {
        matches!(self, Self::Check(check) if check.unsupported_zone())
    }

    pub(super) fn unreachable(&self) -> bool {
        self.vertex().is_some_and(VertexError::unreachable)
    }

    pub(super) const fn blocked(&self) -> bool {
        matches!(self, Self::Blocked { .. })
    }

    pub(super) const fn bad_answer(&self) -> bool {
        matches!(self, Self::Decode { .. })
    }

    pub(super) fn service_failure(&self) -> bool {
        self.vertex()
            .and_then(VertexError::api_code)
            .is_some_and(|code| CHANGE_SERVICE_CODES.contains(&code))
            || self.unreachable()
    }
}

impl fmt::Display for StageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vertex { action, .. } => f.write_str(action),
            Self::NoCandidate { what, reason } => {
                write!(f, "{what} response has no candidate ({reason})")
            }
            Self::Blocked { reason } => write!(f, "schedule poster match input blocked: {reason}"),
            Self::Decode { what, .. } => write!(f, "decode {what} response"),
            Self::Check(check) => check.fmt(f),
        }
    }
}

impl std::error::Error for StageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Vertex { source, .. } => Some(source),
            Self::Decode { source, .. } => Some(source),
            Self::Check(check) => check.source(),
            Self::NoCandidate { .. } | Self::Blocked { .. } => None,
        }
    }
}

impl From<CheckError> for StageError {
    fn from(check: CheckError) -> Self {
        Self::Check(check)
    }
}

pub(super) type Spent<T> = (Result<T, StageError>, Usage);

#[derive(Clone, Debug)]
pub(super) struct Models {
    vertex: Vertex,
    rows: RowsConfig,
}

impl Models {
    pub(super) const fn new(vertex: Vertex, rows: RowsConfig) -> Self {
        Self { vertex, rows }
    }

    async fn generate(
        &self,
        model: &str,
        request: &(Vec<Content>, GenerationConfig),
        stage: (std::time::Duration, Option<Instant>),
    ) -> (Result<Response, VertexError>, Usage) {
        self.vertex
            .generate(&Call {
                model,
                contents: &request.0,
                config: &request.1,
                timeout: Some(stage.0),
                deadline: stage.1,
            })
            .await
    }

    pub(super) async fn extract_rows(
        &self,
        image: &Image,
        prompt: &str,
        deadline: Option<Instant>,
    ) -> Spent<Vec<ExtractedRow>> {
        let stage = &self.rows.extract;
        let request = requests::extract_request(stage, image, prompt);
        let (response, spent) = self
            .generate(&stage.model, &request, (stage.timeout(), deadline))
            .await;
        (
            rows_text(response, "extract poster rows").and_then(|text| decode_poster_rows(&text)),
            spent,
        )
    }

    pub(super) async fn translate_rows(
        &self,
        prompt: &str,
        deadline: Option<Instant>,
    ) -> Spent<Vec<TranslatedRow>> {
        let stage = &self.rows.translate;
        let request = requests::translate_request(stage, prompt);
        let (response, spent) = self
            .generate(&stage.model, &request, (stage.timeout(), deadline))
            .await;
        (
            rows_text(response, "translate poster rows").and_then(|text| decode_poster_rows(&text)),
            spent,
        )
    }

    pub(super) async fn match_post(
        &self,
        prompt: &str,
        deadline: Option<Instant>,
    ) -> Spent<Vec<MatchItem>> {
        let stage = &self.rows.matching;
        let request = requests::match_request(stage, prompt);
        let (response, spent) = self
            .generate(&stage.model, &request, (stage.timeout(), deadline))
            .await;
        let items = response
            .map_err(|source| StageError::Vertex {
                action: "match post",
                source,
            })
            .and_then(|response| match_text(&response))
            .and_then(|text| {
                decode_items(&text).map_err(|source| StageError::Decode {
                    what: "match",
                    source,
                })
            });
        (items, spent)
    }
}

fn rows_text(
    response: Result<Response, VertexError>,
    action: &'static str,
) -> Result<String, StageError> {
    let response = response.map_err(|source| StageError::Vertex { action, source })?;
    response.content().ok_or_else(|| StageError::NoCandidate {
        what: "poster rows",
        reason: response.empty_reason(),
    })
}

fn decode_poster_rows<T: for<'de> serde::Deserialize<'de>>(
    text: &str,
) -> Result<Vec<T>, StageError> {
    decode_rows(text).map_err(|source| StageError::Decode {
        what: "poster rows",
        source,
    })
}

fn match_text(response: &Response) -> Result<String, StageError> {
    if let Some(text) = response.content() {
        return Ok(text);
    }
    if response
        .block_reason
        .as_deref()
        .is_some_and(|reason| !reason.is_empty())
    {
        return Err(StageError::Blocked {
            reason: response.empty_reason(),
        });
    }
    Err(StageError::NoCandidate {
        what: "match",
        reason: response.empty_reason(),
    })
}
