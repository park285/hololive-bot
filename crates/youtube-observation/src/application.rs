#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EntityKind {
    Reconciled(hololive_youtube_reconcile::EntityKind),
    CommunitySubjectHead,
    CommunityWindow,
    CommunityPost,
    ChannelLiveCheck,
    VideoAvailability,
}

impl EntityKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Reconciled(kind) => kind.label(),
            Self::CommunitySubjectHead => "community_subject_head",
            Self::CommunityWindow => "community_window",
            Self::CommunityPost => "community_post",
            Self::ChannelLiveCheck => "youtube_channel_live_check",
            Self::VideoAvailability => "youtube_video_availability",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Decision {
    Reconciled(hololive_youtube_reconcile::Outcome),
    StaleSkipped,
    Canonicalized,
    NotNewerRetained,
    NoCanonicalSession,
    SessionNotLive,
    IdentityUnconfirmed,
    IdentityMismatch,
    LifecycleUntrusted,
    PublicUnavailableNotPositive,
    NoLifecycleFact,
    InvalidEndTimeline,
    NewerEndEvidenceRetained,
    TimeFinalized,
    TimeConflict,
    TimeAttempted,
}

impl Decision {
    pub const APPLIED: Self = Self::Reconciled(hololive_youtube_reconcile::Outcome::Applied);
    pub const KEEP_ENDED: Self = Self::Reconciled(hololive_youtube_reconcile::Outcome::KeepEnded);

    pub const fn label(self) -> &'static str {
        match self {
            Self::Reconciled(outcome) => outcome.into_str(),
            Self::StaleSkipped => "STALE_SKIPPED",
            Self::Canonicalized => "CANONICALIZED",
            Self::NotNewerRetained => "NOT_NEWER_RETAINED",
            Self::NoCanonicalSession => "NO_CANONICAL_SESSION",
            Self::SessionNotLive => "SESSION_NOT_LIVE",
            Self::IdentityUnconfirmed => "IDENTITY_UNCONFIRMED",
            Self::IdentityMismatch => "IDENTITY_MISMATCH",
            Self::LifecycleUntrusted => "LIFECYCLE_UNTRUSTED",
            Self::PublicUnavailableNotPositive => "PUBLIC_UNAVAILABLE_NOT_POSITIVE",
            Self::NoLifecycleFact => "NO_LIFECYCLE_FACT",
            Self::InvalidEndTimeline => "INVALID_END_TIMELINE",
            Self::NewerEndEvidenceRetained => "NEWER_END_EVIDENCE_RETAINED",
            Self::TimeFinalized => "TIME_FINALIZED",
            Self::TimeConflict => "TIME_CONFLICT",
            Self::TimeAttempted => "TIME_ATTEMPTED",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Application {
    pub kind: EntityKind,
    pub key: String,
    pub decision: Decision,
}

impl Application {
    pub fn new(kind: EntityKind, key: impl Into<String>, decision: Decision) -> Self {
        Self {
            kind,
            key: key.into(),
            decision,
        }
    }
}

impl From<hololive_youtube_reconcile::Application> for Application {
    fn from(application: hololive_youtube_reconcile::Application) -> Self {
        Self {
            kind: EntityKind::Reconciled(application.kind),
            key: application.key,
            decision: Decision::Reconciled(application.outcome),
        }
    }
}

pub fn reconciled(applications: Vec<hololive_youtube_reconcile::Application>) -> Vec<Application> {
    applications.into_iter().map(Application::from).collect()
}
