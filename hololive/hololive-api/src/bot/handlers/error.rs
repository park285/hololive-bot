use hololive_shared::member;

use crate::bot::command::CommandType;
use crate::bot::formatter::HelpError;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("{0}")]
    Failed(String),
    #[error("iris reply outcome unknown: {0}")]
    OutcomeUnknown(String),
}

impl SendError {
    pub const fn is_outcome_unknown(&self) -> bool {
        matches!(self, Self::OutcomeUnknown(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("load help images: {0}")]
pub struct HelpImageError(pub String);

#[derive(Debug, thiserror::Error)]
pub enum HandlerError {
    #[error("{0}")]
    Send(#[from] SendError),
    #[error("format help content: {0}")]
    Help(#[from] HelpError),
    #[error("member lookup: {0}")]
    Member(#[from] member::Error),
    #[error("image outcome unknown: {0}")]
    ReplyOutcomeUnknown(#[source] SendError),
    #[error("image send failed ({image}); fallback failed: {fallback}")]
    ImageAndFallbackFailed {
        image: String,
        #[source]
        fallback: SendError,
    },
    #[error("unsupported command: {0}")]
    UnsupportedCommand(CommandType),
}
