mod bundle;
mod context;
mod engine;
mod filters;
mod reader;
mod store;
mod strings;
#[cfg(test)]
mod tests;

pub use bundle::{EntryError, channel_target, check_entries, defaults};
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
pub use store::{Error, Renderer, Request, SNAPSHOT_DIR_ENV, snapshot_directory};

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    strum::EnumString,
    strum::Display,
    strum::IntoStaticStr,
)]
#[strum(const_into_str, serialize_all = "SCREAMING_SNAKE_CASE")]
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
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    strum::EnumString,
    strum::Display,
    strum::IntoStaticStr,
)]
#[strum(const_into_str, serialize_all = "lowercase")]
pub enum Format {
    Plain,
    RichText,
}

impl Format {
    pub const ALL: [Self; 2] = [Self::Plain, Self::RichText];
}
