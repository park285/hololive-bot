use hololive_api_shared::{alarmhttp, scheduleposter};
use hololive_store::member;

use crate::command::CommandType;
use crate::failuretext::distinct_causes;
use crate::formatter::HelpError;
use crate::messaging::ErrorKey;
use crate::render::ScheduleError;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("{0}")]
    Failed(String),
    #[error("iris reply outcome unknown: {0}")]
    OutcomeUnknown(String),
    #[error("iris reply outcome unknown: {0}")]
    Diverged(String),
}

impl SendError {
    pub const fn is_outcome_unknown(&self) -> bool {
        matches!(self, Self::OutcomeUnknown(_) | Self::Diverged(_))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum NoticeStageError {
    #[error("prepare notice: {0}")]
    Prepare(#[from] SendError),
    #[error("record notice: {0}")]
    Record(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("record notice: {0}")]
    Timeout(#[from] tokio::time::error::Elapsed),
}

impl NoticeStageError {
    pub const fn is_outcome_unknown(&self) -> bool {
        match self {
            Self::Prepare(error) => error.is_outcome_unknown(),
            Self::Record(_) | Self::Timeout(_) => true,
        }
    }
}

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
    #[error("render schedule card: {0}")]
    ScheduleRender(#[from] ScheduleError),
    #[error(
        "send schedule poster not found: message_strings misc/schedule_poster_not_found has no text"
    )]
    SchedulePosterNotFoundEmpty,
    #[error("schedule poster notice: {0}")]
    SchedulePoster(#[from] scheduleposter::Error),
    #[error("live subscriber rooms: {0}")]
    LiveRooms(#[from] alarmhttp::Error),
    #[error("deliver schedule notice {notice_id}: deadline exceeded")]
    NoticeTimeout {
        notice_id: i64,
        #[source]
        source: tokio::time::error::Elapsed,
    },
    #[error("deliver schedule notice {notice_id} failed for {failed_rooms} rooms: {source}")]
    NoticeRooms {
        notice_id: i64,
        failed_rooms: usize,
        #[source]
        source: NoticeStageError,
    },
    #[error("unsupported command: {0}")]
    UnsupportedCommand(CommandType),
    #[error("command failed after error reply: {0:?}")]
    Reported(ErrorKey),
}

impl HandlerError {
    pub const fn is_outcome_unknown(&self) -> bool {
        match self {
            Self::Send(error) | Self::ReplyOutcomeUnknown(error) => error.is_outcome_unknown(),
            Self::ImageAndFallbackFailed { fallback, .. } => fallback.is_outcome_unknown(),
            Self::NoticeRooms { source, .. } => source.is_outcome_unknown(),
            Self::NoticeTimeout { .. } => true,
            _ => false,
        }
    }

    pub fn log_text(&self) -> String {
        match self {
            Self::ScheduleRender(error @ ScheduleError::Timeout) => error.to_string(),
            Self::Member(_) | Self::ScheduleRender(_) => distinct_causes(self),
            _ => self.to_string(),
        }
    }
}
