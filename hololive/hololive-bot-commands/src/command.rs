use std::fmt;

use hololive_shared::contracts::alarm::{AlarmKind, GradeRegion};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandType {
    Live,
    Upcoming,
    Schedule,
    SchedulePoster,
    EventGrade,
    Help,
    AlarmAdd,
    AlarmRemove,
    AlarmList,
    AlarmClear,
    AlarmInvalid,
    MemberInfo,
    Calendar,
    BroadcastHistory,
    BroadcastThumbnail,
    BroadcastTime,
    Unknown,
}

impl CommandType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Upcoming => "upcoming",
            Self::Schedule => "schedule",
            Self::SchedulePoster => "schedule_poster",
            Self::EventGrade => "event_grade",
            Self::Help => "help",
            Self::AlarmAdd => "alarm_add",
            Self::AlarmRemove => "alarm_remove",
            Self::AlarmList => "alarm_list",
            Self::AlarmClear => "alarm_clear",
            Self::AlarmInvalid => "alarm_invalid",
            Self::MemberInfo => "member_info",
            Self::Calendar => "calendar",
            Self::BroadcastHistory => "broadcast_history",
            Self::BroadcastThumbnail => "broadcast_thumbnail",
            Self::BroadcastTime => "broadcast_time",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for CommandType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Context {
    pub room: String,
    pub thread_id: Option<String>,
    pub user_id: String,
    pub user_name: String,
    pub message: String,
    pub message_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Upcoming {
    pub member: String,
    pub limit: i64,
    pub all: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schedule {
    pub member: String,
    pub days: i64,
    pub raw_command: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BroadcastHistory {
    pub member: String,
    pub broadcast_type: String,
    pub topic: String,
    pub days: i64,
    pub limit: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BroadcastTime {
    pub member: String,
    pub days: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlarmSelection {
    Kind(AlarmKind),
    All,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AlarmTarget {
    pub member: String,
    pub selection: Option<AlarmSelection>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventGrade {
    pub score: i64,
    pub region: GradeRegion,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Calendar {
    pub month: Option<u8>,
    pub month_offset: i8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Live { member: String },
    Upcoming(Upcoming),
    Schedule(Schedule),
    SchedulePoster { member: String },
    EventGrade(Option<EventGrade>),
    Help,
    AlarmAdd(AlarmTarget),
    AlarmRemove(AlarmTarget),
    AlarmList,
    AlarmClear,
    AlarmInvalid,
    MemberInfo { query: String },
    Calendar(Calendar),
    BroadcastHistory(BroadcastHistory),
    BroadcastThumbnail { video_id: String },
    BroadcastTime(BroadcastTime),
    Unknown,
}

impl Command {
    pub const fn command_type(&self) -> CommandType {
        match self {
            Self::Live { .. } => CommandType::Live,
            Self::Upcoming(_) => CommandType::Upcoming,
            Self::Schedule(_) => CommandType::Schedule,
            Self::SchedulePoster { .. } => CommandType::SchedulePoster,
            Self::EventGrade(_) => CommandType::EventGrade,
            Self::Help => CommandType::Help,
            Self::AlarmAdd(_) => CommandType::AlarmAdd,
            Self::AlarmRemove(_) => CommandType::AlarmRemove,
            Self::AlarmList => CommandType::AlarmList,
            Self::AlarmClear => CommandType::AlarmClear,
            Self::AlarmInvalid => CommandType::AlarmInvalid,
            Self::MemberInfo { .. } => CommandType::MemberInfo,
            Self::Calendar(_) => CommandType::Calendar,
            Self::BroadcastHistory(_) => CommandType::BroadcastHistory,
            Self::BroadcastThumbnail { .. } => CommandType::BroadcastThumbnail,
            Self::BroadcastTime(_) => CommandType::BroadcastTime,
            Self::Unknown => CommandType::Unknown,
        }
    }
}
