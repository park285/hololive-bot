use http::StatusCode;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("holodex: config: {0}")]
    Config(String),
    #[error("holodex: api: Circuit breaker open: status=503")]
    CircuitOpen,
    #[error("holodex: api: {url}: status={}", status.as_u16())]
    Status { url: String, status: StatusCode },
    #[error("holodex: api: Server error: {code}: status={code}", code = .0.as_u16())]
    Server(StatusCode),
    #[error("HTTP request failed: {message}")]
    Transport { message: String, timeout: bool },
    #[error("read response: {0}")]
    Body(String),
    #[error("wait for rate limiter: {0}")]
    RateLimiter(String),
    #[error("unmarshal holodex response: {0}")]
    Decode(String),
    #[error("holodex request failed after {0} attempts")]
    Exhausted(u32),
}

impl Error {
    pub const fn is_timeout(&self) -> bool {
        matches!(self, Self::Transport { timeout: true, .. })
    }

    pub const fn status(&self) -> Option<StatusCode> {
        match self {
            Self::CircuitOpen => Some(StatusCode::SERVICE_UNAVAILABLE),
            Self::Status { status, .. } | Self::Server(status) => Some(*status),
            _ => None,
        }
    }
}
