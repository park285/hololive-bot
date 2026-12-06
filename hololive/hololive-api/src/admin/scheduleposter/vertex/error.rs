use std::fmt;

use serde::Deserialize;

const MAX_ERROR_BODY_BYTES: usize = 64 << 10;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ApiError {
    pub code: i64,
    pub message: String,
    pub status: String,
}

#[derive(Debug)]
pub enum VertexError {
    Api(ApiError),
    Unreachable(Box<dyn std::error::Error + Send + Sync>),
    Transport(reqwest::Error),
    Timeout,
    InvalidChunk,
    Incomplete,
}

impl VertexError {
    pub(super) fn from_reqwest(error: reqwest::Error) -> Self {
        if error.is_connect() {
            Self::Unreachable(Box::new(error))
        } else {
            Self::Transport(error)
        }
    }

    pub const fn api_code(&self) -> Option<i64> {
        match self {
            Self::Api(error) => Some(error.code),
            _ => None,
        }
    }

    pub const fn unreachable(&self) -> bool {
        matches!(self, Self::Unreachable(_))
    }

    pub const fn retryable(&self) -> bool {
        !matches!(self.api_code(), Some(400 | 401 | 403 | 404))
    }
}

impl fmt::Display for VertexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Api(error) => {
                write!(f, "vertex ai returned HTTP {} {}", error.code, error.status)
            }
            Self::Unreachable(_) => f.write_str("vertex ai is unreachable"),
            Self::Transport(_) => f.write_str("vertex ai request failed"),
            Self::Timeout => f.write_str("vertex ai request timed out"),
            Self::InvalidChunk => f.write_str("vertex ai sent an invalid stream chunk"),
            Self::Incomplete => {
                f.write_str("schedule poster model stream ended before the model finished")
            }
        }
    }
}

impl std::error::Error for VertexError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unreachable(error) => Some(error.as_ref()),
            Self::Transport(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct Envelope {
    error: Option<ApiError>,
}

pub(super) async fn read_api_error(mut response: reqwest::Response) -> ApiError {
    let status = response.status();
    let fallback = || ApiError {
        code: i64::from(status.as_u16()),
        status: status.to_string(),
        message: String::new(),
    };
    let mut body = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_ERROR_BODY_BYTES {
            break;
        }
    }
    match serde_json::from_slice::<Envelope>(&body) {
        Ok(Envelope { error: Some(error) }) => error,
        _ => fallback(),
    }
}
