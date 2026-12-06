use std::fmt;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres;
use hololive_shared::youtube::contentid::IdentityError;

#[derive(Debug)]
pub enum WriteError {
    Query {
        action: &'static str,
        source: postgres::Error,
    },
    Record {
        action: &'static str,
        index: usize,
        problem: RecordProblem,
    },
    Notification {
        index: usize,
    },
    Payload {
        subject: Subject,
        problem: PayloadProblem,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    Video(String),
    Post(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum RecordProblem {
    UnsupportedKind(OutboxKind),
    EmptyContentId,
    EmptyChannelId,
    Identity(IdentityError),
}

#[derive(Debug, PartialEq, Eq)]
pub enum PayloadProblem {
    ContentId(IdentityError),
    ResourceId(IdentityError),
    CanonicalPostId(IdentityError),
    ResourceMismatch { got: String, want: String },
    CanonicalMismatch { got: String, want: String },
    PublishedAtUnexpected,
    PublishedAtMissing,
    PublishedAtMismatch { got: String, want: String },
}

impl WriteError {
    pub(super) const fn query(action: &'static str) -> impl FnOnce(postgres::Error) -> Self {
        move |source| Self::Query { action, source }
    }
}

impl fmt::Display for Subject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Video(id) => write!(f, "video {id}"),
            Self::Post(id) => write!(f, "post {id}"),
        }
    }
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Query { action, .. } => f.write_str(action),
            Self::Record {
                action,
                index,
                problem,
            } => write!(f, "{action}: normalize record at index {index}: {problem}"),
            Self::Notification { index } => write!(
                f,
                "validate notification dedupe key at index {index}: content id is empty"
            ),
            Self::Payload { subject, problem } => write!(f, "{subject}: {problem}"),
        }
    }
}

impl fmt::Display for RecordProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedKind(kind) => write!(f, "unsupported tracking kind: {kind}"),
            Self::EmptyContentId => f.write_str("content id is empty"),
            Self::EmptyChannelId => f.write_str("channel id is empty"),
            Self::Identity(_) => f.write_str("canonicalize identity"),
        }
    }
}

impl fmt::Display for PayloadProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ContentId(_) => f.write_str("normalize content id"),
            Self::ResourceId(_) => f.write_str("normalize payload resource id"),
            Self::CanonicalPostId(_) => f.write_str("normalize canonical_post_id"),
            Self::ResourceMismatch { got, want } => {
                write!(f, "payload resource id mismatch: got {got} want {want}")
            }
            Self::CanonicalMismatch { got, want } => {
                write!(
                    f,
                    "payload canonical_post_id mismatch: got {got} want {want}"
                )
            }
            Self::PublishedAtUnexpected => {
                f.write_str("payload published_at set while record is empty")
            }
            Self::PublishedAtMissing => f.write_str("payload missing published_at"),
            Self::PublishedAtMismatch { got, want } => {
                write!(f, "payload published_at mismatch: got {got} want {want}")
            }
        }
    }
}

impl std::error::Error for WriteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Query { source, .. } => Some(source),
            Self::Record { problem, .. } => problem.identity(),
            Self::Payload { problem, .. } => problem.identity(),
            Self::Notification { .. } => None,
        }
    }
}

impl RecordProblem {
    fn identity(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Identity(error) => Some(error),
            _ => None,
        }
    }
}

impl PayloadProblem {
    fn identity(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ContentId(error) | Self::ResourceId(error) | Self::CanonicalPostId(error) => {
                Some(error)
            }
            _ => None,
        }
    }
}
