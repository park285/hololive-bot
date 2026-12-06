pub mod content;
pub mod live;
pub mod photo;
pub mod profile;
pub mod schedule;

#[cfg(test)]
mod tests;

pub const MAX_APPLICATIONS: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EntityKind {
    ScheduleItem,
    LiveSession,
    ChannelProfile,
    ChannelPhoto,
    Video,
    ContentChannelHead,
}

impl EntityKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ScheduleItem => "youtube_schedule_item",
            Self::LiveSession => "youtube_live_session",
            Self::ChannelProfile => "youtube_channel_profile",
            Self::ChannelPhoto => "youtube_channel_photo",
            Self::Video => "youtube_video",
            Self::ContentChannelHead => "content_channel_head",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Outcome {
    Applied,
    ScheduleMerged,
    OlderRetained,
    Conflict,
    InvalidRetained,
    ClearPending,
    ClearDisabled,
    Cleared,
    CanonicalUnchanged,
    ChangePending,
    ChangeDisabled,
    OlderPositiveRetained,
    ConflictKeep,
    Replay,
    Ended,
    EndCandidate,
    EndCandidateCleared,
    KeepEnded,
    LiveStartUnconfirmed,
    LiveWithoutPositiveRetained,
    NewerPositiveRetained,
    UnresolvableIgnored,
    UnresolvableRetained,
    UnresolvableTracked,
}

impl Outcome {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Applied => "APPLIED",
            Self::ScheduleMerged => "SCHEDULE_MERGED",
            Self::OlderRetained => "OLDER_RETAINED",
            Self::Conflict => "CONFLICT",
            Self::InvalidRetained => "INVALID_RETAINED",
            Self::ClearPending => "CLEAR_PENDING",
            Self::ClearDisabled => "CLEAR_DISABLED",
            Self::Cleared => "CLEARED",
            Self::CanonicalUnchanged => "CANONICAL_UNCHANGED",
            Self::ChangePending => "CHANGE_PENDING",
            Self::ChangeDisabled => "CHANGE_DISABLED",
            Self::OlderPositiveRetained => "OLDER_POSITIVE_RETAINED",
            Self::ConflictKeep => "CONFLICT_KEEP",
            Self::Replay => "REPLAY",
            Self::Ended => "ENDED",
            Self::EndCandidate => "END_CANDIDATE",
            Self::EndCandidateCleared => "END_CANDIDATE_CLEARED",
            Self::KeepEnded => "KEEP_ENDED",
            Self::LiveStartUnconfirmed => "LIVE_START_UNCONFIRMED",
            Self::LiveWithoutPositiveRetained => "LIVE_WITHOUT_POSITIVE_RETAINED",
            Self::NewerPositiveRetained => "NEWER_POSITIVE_RETAINED",
            Self::UnresolvableIgnored => "UNRESOLVABLE_IGNORED",
            Self::UnresolvableRetained => "UNRESOLVABLE_RETAINED",
            Self::UnresolvableTracked => "UNRESOLVABLE_TRACKED",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Application {
    pub kind: EntityKind,
    pub key: String,
    pub outcome: Outcome,
}

impl Application {
    pub fn new(kind: EntityKind, key: impl Into<String>, outcome: Outcome) -> Self {
        Self {
            kind,
            key: key.into(),
            outcome,
        }
    }
}

fn bounded(mut applications: Vec<Application>) -> Vec<Application> {
    applications.truncate(MAX_APPLICATIONS);
    applications
}
