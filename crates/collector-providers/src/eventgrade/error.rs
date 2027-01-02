use thiserror::Error;

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ClientError {
    #[error("event grade secret file unavailable")]
    SecretUnavailable,
    #[error("event grade secret must be a private read-only regular file")]
    SecretNotPrivate,
    #[error("invalid event grade secret document")]
    SecretDocument,
    #[error("invalid event grade credentials")]
    SecretCredentials,
    #[error("event grade TLS configuration failed: {0}")]
    Tls(String),
    #[error("invalid event grade request")]
    RequestInvalid,
    #[error("event grade client is closed")]
    Closed,
    #[error("event grade upstream error: {0}")]
    Upstream(String),
}
