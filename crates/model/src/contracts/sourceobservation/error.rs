use thiserror::Error;

#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("{}", self.message())]
pub enum ObservationError {
    PayloadTooLarge(String),
    Invalid(String),
}

impl ObservationError {
    pub(super) fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    pub fn message(&self) -> &str {
        match self {
            Self::PayloadTooLarge(message) | Self::Invalid(message) => message,
        }
    }
}

pub(super) type Checked<T> = Result<T, ObservationError>;

pub(super) fn reject<T>(message: impl Into<String>) -> Checked<T> {
    Err(ObservationError::invalid(message))
}
