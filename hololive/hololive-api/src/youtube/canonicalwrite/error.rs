use std::fmt;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres;
use hololive_shared::youtube::contentid::IdentityError;

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("{action}")]
    Query {
        action: &'static str,
        source: postgres::Error,
    },
    #[error("{action}: normalize record at index {index}")]
    Record {
        action: &'static str,
        index: usize,
        #[source]
        problem: RecordProblem,
    },
    #[error("validate notification dedupe key at index {index}: content id is empty")]
    Notification { index: usize },
    #[error("{subject}")]
    Payload {
        subject: Subject,
        #[source]
        problem: PayloadProblem,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    Video(String),
    Post(String),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum RecordProblem {
    #[error("unsupported tracking kind: {0}")]
    UnsupportedKind(OutboxKind),
    #[error("content id is empty")]
    EmptyContentId,
    #[error("channel id is empty")]
    EmptyChannelId,
    #[error("canonicalize identity")]
    Identity(#[source] IdentityError),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum PayloadProblem {
    #[error("normalize content id")]
    ContentId(#[source] IdentityError),
    #[error("normalize payload resource id")]
    ResourceId(#[source] IdentityError),
    #[error("normalize canonical_post_id")]
    CanonicalPostId(#[source] IdentityError),
    #[error("payload resource id mismatch: got {got} want {want}")]
    ResourceMismatch { got: String, want: String },
    #[error("payload canonical_post_id mismatch: got {got} want {want}")]
    CanonicalMismatch { got: String, want: String },
    #[error("payload published_at set while record is empty")]
    PublishedAtUnexpected,
    #[error("payload missing published_at")]
    PublishedAtMissing,
    #[error("payload published_at mismatch: got {got} want {want}")]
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
