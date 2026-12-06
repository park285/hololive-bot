use std::fmt;
use std::str::FromStr;

use hololive_shared::contracts::sourceobservation::{ObservationKind as Kind, Provider};
use thiserror::Error;

use super::SCHEDULE_SUBJECT;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JobKind {
    CommunityCollect,
    YoutubejsContent,
    YoutubejsChannelLive,
    YoutubejsChannelLiveCheck,
    YoutubejsChannelMetadata,
    YoutubejsVideoLive,
    HolodexLive,
    HolodexMetadata,
    HolodexSchedule,
    OfficialSchedule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobClass {
    Subject,
    Global,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobMembership {
    ExactSubject,
    CurrentProjection,
}

#[derive(Debug, PartialEq, Eq)]
pub struct JobContract {
    kind: JobKind,
    provider: Provider,
    class: JobClass,
    membership: JobMembership,
    lease_subject: Option<&'static str>,
    emissions: &'static [Kind],
    cadence: &'static [Kind],
    roster: &'static [Kind],
    requested: &'static [Kind],
}

const fn youtube(kind: JobKind, kinds: &'static [Kind]) -> JobContract {
    JobContract {
        kind,
        provider: Provider::YouTubeJs,
        class: JobClass::Subject,
        membership: JobMembership::ExactSubject,
        lease_subject: None,
        emissions: kinds,
        cadence: kinds,
        roster: &[],
        requested: kinds,
    }
}

const fn holodex(kind: JobKind, subject: &'static str, kinds: &'static [Kind]) -> JobContract {
    JobContract {
        kind,
        provider: Provider::Holodex,
        class: JobClass::Global,
        membership: JobMembership::CurrentProjection,
        lease_subject: Some(subject),
        emissions: kinds,
        cadence: kinds,
        roster: kinds,
        requested: kinds,
    }
}

static COMMUNITY_COLLECT: JobContract = youtube(JobKind::CommunityCollect, &[Kind::CommunityPage]);
static YOUTUBEJS_CONTENT: JobContract = youtube(
    JobKind::YoutubejsContent,
    &[Kind::ShortsList, Kind::VideoList],
);
static YOUTUBEJS_CHANNEL_LIVE: JobContract =
    youtube(JobKind::YoutubejsChannelLive, &[Kind::LiveSnapshot]);
static YOUTUBEJS_CHANNEL_LIVE_CHECK: JobContract = youtube(
    JobKind::YoutubejsChannelLiveCheck,
    &[Kind::ChannelLiveCheck],
);
static YOUTUBEJS_CHANNEL_METADATA: JobContract = youtube(
    JobKind::YoutubejsChannelMetadata,
    &[Kind::ChannelPhoto, Kind::ChannelProfile],
);
static YOUTUBEJS_VIDEO_LIVE: JobContract =
    youtube(JobKind::YoutubejsVideoLive, &[Kind::VideoLiveCheck]);
static HOLODEX_LIVE: JobContract = holodex(
    JobKind::HolodexLive,
    "global:holodex_live",
    &[Kind::LiveSnapshot],
);
static HOLODEX_METADATA: JobContract = holodex(
    JobKind::HolodexMetadata,
    "global:holodex_metadata",
    &[Kind::ChannelPhoto],
);
static HOLODEX_SCHEDULE: JobContract = JobContract {
    kind: JobKind::HolodexSchedule,
    provider: Provider::Holodex,
    class: JobClass::Global,
    membership: JobMembership::CurrentProjection,
    lease_subject: Some("global:holodex_schedule"),
    emissions: &[Kind::Schedule],
    cadence: &[Kind::Schedule],
    roster: &[Kind::LiveSnapshot],
    requested: &[Kind::LiveSnapshot, Kind::Schedule],
};
static OFFICIAL_SCHEDULE: JobContract = JobContract {
    kind: JobKind::OfficialSchedule,
    provider: Provider::HololiveOfficial,
    class: JobClass::Global,
    membership: JobMembership::ExactSubject,
    lease_subject: Some(SCHEDULE_SUBJECT),
    emissions: &[Kind::Schedule],
    cadence: &[Kind::Schedule],
    roster: &[],
    requested: &[Kind::Schedule],
};

impl JobKind {
    pub const ALL: [Self; 10] = [
        Self::CommunityCollect,
        Self::YoutubejsContent,
        Self::YoutubejsChannelLive,
        Self::YoutubejsChannelLiveCheck,
        Self::YoutubejsChannelMetadata,
        Self::YoutubejsVideoLive,
        Self::HolodexLive,
        Self::HolodexMetadata,
        Self::HolodexSchedule,
        Self::OfficialSchedule,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CommunityCollect => "community_collect",
            Self::YoutubejsContent => "youtubejs_content",
            Self::YoutubejsChannelLive => "youtubejs_channel_live",
            Self::YoutubejsChannelLiveCheck => "youtubejs_channel_live_check",
            Self::YoutubejsChannelMetadata => "youtubejs_channel_metadata",
            Self::YoutubejsVideoLive => "youtubejs_video_live",
            Self::HolodexLive => "holodex_live",
            Self::HolodexMetadata => "holodex_metadata",
            Self::HolodexSchedule => "holodex_schedule",
            Self::OfficialSchedule => "official_schedule",
        }
    }

    pub fn lookup(provider: Provider, value: &str) -> Option<Self> {
        value
            .parse::<Self>()
            .ok()
            .filter(|kind| kind.provider() == provider)
    }

    pub const fn provider(self) -> Provider {
        self.contract().provider
    }

    pub const fn contract(self) -> &'static JobContract {
        match self {
            Self::CommunityCollect => &COMMUNITY_COLLECT,
            Self::YoutubejsContent => &YOUTUBEJS_CONTENT,
            Self::YoutubejsChannelLive => &YOUTUBEJS_CHANNEL_LIVE,
            Self::YoutubejsChannelLiveCheck => &YOUTUBEJS_CHANNEL_LIVE_CHECK,
            Self::YoutubejsChannelMetadata => &YOUTUBEJS_CHANNEL_METADATA,
            Self::YoutubejsVideoLive => &YOUTUBEJS_VIDEO_LIVE,
            Self::HolodexLive => &HOLODEX_LIVE,
            Self::HolodexMetadata => &HOLODEX_METADATA,
            Self::HolodexSchedule => &HOLODEX_SCHEDULE,
            Self::OfficialSchedule => &OFFICIAL_SCHEDULE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown collection job kind")]
pub struct ParseJobKindError;

impl FromStr for JobKind {
    type Err = ParseJobKindError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == value)
            .ok_or(ParseJobKindError)
    }
}

impl fmt::Display for JobKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}", self.provider().as_str(), self.as_str())
    }
}

impl JobClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Subject => "SUBJECT",
            Self::Global => "GLOBAL",
        }
    }
}

impl JobMembership {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExactSubject => "EXACT_SUBJECT",
            Self::CurrentProjection => "CURRENT_PROJECTION",
        }
    }
}

impl JobContract {
    pub const fn kind(&self) -> JobKind {
        self.kind
    }

    pub const fn provider(&self) -> Provider {
        self.provider
    }

    pub const fn class(&self) -> JobClass {
        self.class
    }

    pub const fn membership(&self) -> JobMembership {
        self.membership
    }

    pub const fn lease_subject(&self) -> Option<&'static str> {
        self.lease_subject
    }

    pub const fn emissions(&self) -> &'static [Kind] {
        self.emissions
    }

    pub const fn cadence_kinds(&self) -> &'static [Kind] {
        self.cadence
    }

    pub const fn roster_kinds(&self) -> &'static [Kind] {
        self.roster
    }

    pub const fn requested_kinds(&self) -> &'static [Kind] {
        self.requested
    }

    pub fn emits(&self, kind: Kind) -> bool {
        self.emissions.contains(&kind)
    }

    pub fn uses_roster(&self, kind: Kind) -> bool {
        self.roster.contains(&kind)
    }
}
