use std::time::Duration;

pub const READY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cache config: {0}")]
    Config(String),
    #[error("cache connect: {0}")]
    Connect(#[source] redis::RedisError),
    #[error("cache ping: not ready within {}s", READY_TIMEOUT.as_secs())]
    NotReady,
    #[error("{operation}: {source}")]
    Command {
        operation: &'static str,
        #[source]
        source: redis::RedisError,
    },
    #[error("{operation}: {detail}")]
    Reply {
        operation: &'static str,
        detail: String,
    },
}

impl Error {
    pub fn category(&self) -> &'static str {
        match self {
            Self::Config(_) => "config",
            Self::NotReady => "not_ready",
            Self::Reply { .. } => "invalid_reply",
            Self::Connect(source) | Self::Command { source, .. } => match source.kind() {
                redis::ErrorKind::Server(redis::ServerErrorKind::BusyLoading) => "loading",
                redis::ErrorKind::Server(redis::ServerErrorKind::NoPerm) => "permission",
                redis::ErrorKind::AuthenticationFailed => "authentication",
                _ if source.is_timeout() => "timeout",
                _ if source.is_connection_dropped() => "disconnected",
                _ => "redis",
            },
        }
    }
}

pub const fn command(operation: &'static str) -> impl Fn(redis::RedisError) -> Error {
    move |source| Error::Command { operation, source }
}
