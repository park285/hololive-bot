use std::fmt;
use std::str::FromStr;

mod context;
mod engine;
mod filters;
mod migration;
mod reader;
mod store;
mod strings;
#[cfg(test)]
mod tests;

pub use context::{
    AlarmAdded, AlarmCleared, AlarmDispatch, AlarmDispatchGroup, AlarmList, AlarmListEntry,
    AlarmRemoved, AmbiguousCandidate, AmbiguousMember, Calendar, CalendarDay, CalendarEntry,
    Celebration, ChannelSchedule, Context, DirectoryEntry, DirectoryGroup, Help, LiveStream,
    LiveStreams, MemberDirectory, MemberLookup, MemberNoUpcoming, OutboxGroup, OutboxGroupItem,
    OutboxPost, Profile, ProfileLink, ProfileRow, ScheduleEntry, UpcomingStream, UpcomingStreams,
    XSpaceStarted,
};
pub use engine::contract;
pub use engine::{Invalid, RenderError, validate};
pub use filters::register as register_filters;
pub use migration::{ImportError, channel_target, check_entries, import};
pub use store::{Error, Renderer, Request, SNAPSHOT_DIR_ENV, snapshot_directory};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TemplateKey {
    OutboxShorts,
    OutboxCommunity,
    OutboxVideo,
    OutboxVideoGroup,
    OutboxShortsGroup,
    OutboxCommunityGroup,
    AlarmDispatchNotification,
    AlarmDispatchNotificationGroup,
    XSpaceStarted,
    CmdAlarmList,
    CmdLiveStreams,
    CmdUpcomingStreams,
    CmdHelp,
    CmdMemberDirectory,
    CmdProfile,
    CmdChannelSchedule,
    CmdAlarmAdded,
    CmdAlarmRemoved,
    CmdAlarmCleared,
    CmdCalendar,
    CmdMemberNotLive,
    CmdMemberNoUpcoming,
    CmdMemberNotFound,
    CmdAmbiguousMember,
    CelebrationBirthday,
    CelebrationAnniversary,
}

impl TemplateKey {
    pub const ALL: [Self; 26] = [
        Self::OutboxShorts,
        Self::OutboxCommunity,
        Self::OutboxVideo,
        Self::OutboxVideoGroup,
        Self::OutboxShortsGroup,
        Self::OutboxCommunityGroup,
        Self::AlarmDispatchNotification,
        Self::AlarmDispatchNotificationGroup,
        Self::XSpaceStarted,
        Self::CmdAlarmList,
        Self::CmdLiveStreams,
        Self::CmdUpcomingStreams,
        Self::CmdHelp,
        Self::CmdMemberDirectory,
        Self::CmdProfile,
        Self::CmdChannelSchedule,
        Self::CmdAlarmAdded,
        Self::CmdAlarmRemoved,
        Self::CmdAlarmCleared,
        Self::CmdCalendar,
        Self::CmdMemberNotLive,
        Self::CmdMemberNoUpcoming,
        Self::CmdMemberNotFound,
        Self::CmdAmbiguousMember,
        Self::CelebrationBirthday,
        Self::CelebrationAnniversary,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OutboxShorts => "OUTBOX_SHORTS",
            Self::OutboxCommunity => "OUTBOX_COMMUNITY",
            Self::OutboxVideo => "OUTBOX_VIDEO",
            Self::OutboxVideoGroup => "OUTBOX_VIDEO_GROUP",
            Self::OutboxShortsGroup => "OUTBOX_SHORTS_GROUP",
            Self::OutboxCommunityGroup => "OUTBOX_COMMUNITY_GROUP",
            Self::AlarmDispatchNotification => "ALARM_DISPATCH_NOTIFICATION",
            Self::AlarmDispatchNotificationGroup => "ALARM_DISPATCH_NOTIFICATION_GROUP",
            Self::XSpaceStarted => "X_SPACE_STARTED",
            Self::CmdAlarmList => "CMD_ALARM_LIST",
            Self::CmdLiveStreams => "CMD_LIVE_STREAMS",
            Self::CmdUpcomingStreams => "CMD_UPCOMING_STREAMS",
            Self::CmdHelp => "CMD_HELP",
            Self::CmdMemberDirectory => "CMD_MEMBER_DIRECTORY",
            Self::CmdProfile => "CMD_PROFILE",
            Self::CmdChannelSchedule => "CMD_CHANNEL_SCHEDULE",
            Self::CmdAlarmAdded => "CMD_ALARM_ADDED",
            Self::CmdAlarmRemoved => "CMD_ALARM_REMOVED",
            Self::CmdAlarmCleared => "CMD_ALARM_CLEARED",
            Self::CmdCalendar => "CMD_CALENDAR",
            Self::CmdMemberNotLive => "CMD_MEMBER_NOT_LIVE",
            Self::CmdMemberNoUpcoming => "CMD_MEMBER_NO_UPCOMING",
            Self::CmdMemberNotFound => "CMD_MEMBER_NOT_FOUND",
            Self::CmdAmbiguousMember => "CMD_AMBIGUOUS_MEMBER",
            Self::CelebrationBirthday => "CELEBRATION_BIRTHDAY",
            Self::CelebrationAnniversary => "CELEBRATION_ANNIVERSARY",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown template key")]
pub struct ParseTemplateKeyError;

impl FromStr for TemplateKey {
    type Err = ParseTemplateKeyError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|key| key.as_str() == value)
            .ok_or(ParseTemplateKeyError)
    }
}

impl fmt::Display for TemplateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Format {
    Plain,
    RichText,
}

impl Format {
    pub const ALL: [Self; 2] = [Self::Plain, Self::RichText];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::RichText => "richtext",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown template format")]
pub struct ParseFormatError;

impl FromStr for Format {
    type Err = ParseFormatError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|format| format.as_str() == value)
            .ok_or(ParseFormatError)
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
