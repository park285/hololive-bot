use std::fmt;

use http::StatusCode;

#[derive(Debug)]
pub enum Error {
    Config(String),
    CircuitOpen,
    Status { url: String, status: StatusCode },
    Server(StatusCode),
    Transport { message: String, timeout: bool },
    Body(String),
    RateLimiter(String),
    Decode(String),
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

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(message) => write!(f, "holodex: config: {message}"),
            Self::CircuitOpen => f.write_str("holodex: api: Circuit breaker open: status=503"),
            Self::Status { url, status } => {
                write!(f, "holodex: api: {url}: status={}", status.as_u16())
            }
            Self::Server(status) => write!(
                f,
                "holodex: api: Server error: {0}: status={0}",
                status.as_u16()
            ),
            Self::Transport { message, .. } => write!(f, "HTTP request failed: {message}"),
            Self::Body(message) => write!(f, "read response: {message}"),
            Self::RateLimiter(message) => write!(f, "wait for rate limiter: {message}"),
            Self::Decode(message) => write!(f, "unmarshal holodex response: {message}"),
            Self::Exhausted(attempts) => {
                write!(f, "holodex request failed after {attempts} attempts")
            }
        }
    }
}

impl std::error::Error for Error {}
