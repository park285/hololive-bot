use serde::Deserialize;

const MAX_ERROR_BODY_BYTES: usize = 64 << 10;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ApiError {
    pub code: i64,
    pub message: String,
    pub status: String,
}

#[derive(Debug, thiserror::Error)]
pub enum VertexError {
    #[error("vertex ai returned HTTP {code} {status}", code = .0.code, status = .0.status)]
    Api(ApiError),
    #[error("vertex ai is unreachable")]
    Unreachable(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("vertex ai request failed")]
    Transport(#[source] reqwest::Error),
    #[error("vertex ai request timed out")]
    Timeout,
    #[error("vertex ai sent an invalid stream chunk")]
    InvalidChunk,
    #[error("vertex ai response exceeds the size limit")]
    TooLarge,
    #[error("schedule poster model stream ended before the model finished")]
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
        match self.api_code() {
            Some(408 | 409 | 429 | 499) => true,
            Some(400..=499) => false,
            _ => true,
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
        Ok(Envelope {
            error: Some(mut error),
        }) => {
            if error.code == 0 {
                error.code = i64::from(status.as_u16());
            }
            error
        }
        _ => fallback(),
    }
}
