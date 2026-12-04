use std::error::Error;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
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

impl fmt::Display for ObservationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

impl Error for ObservationError {}

pub(super) type Checked<T> = Result<T, ObservationError>;

pub(super) fn reject<T>(message: impl Into<String>) -> Checked<T> {
    Err(ObservationError::invalid(message))
}
