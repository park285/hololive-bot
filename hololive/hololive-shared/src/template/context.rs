use std::collections::BTreeMap;

use minijinja::Value;
use minijinja::value::{Serde, ValueKind};
use serde::{Deserialize, Serialize};

use super::TemplateKey;

pub trait Context: Serialize + Default {
    const KEYS: &'static [TemplateKey];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OutboxKind {
    #[default]
    NewVideo,
    NewShort,
    LiveStream,
    CommunityPost,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CelebrationKind {
    #[default]
    Birthday,
    Anniversary,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxPost {
    pub member_name: String,
    pub kind: OutboxKind,
    pub title: String,
    pub url: String,
    pub content_text: String,
    pub video_id: String,
    pub post_id: String,
    pub is_premiere: bool,
    pub is_upcoming_premiere: bool,
    pub minutes_until_premiere: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxGroup {
    pub member_name: String,
    pub kind: OutboxKind,
    pub count: i64,
    pub items: Vec<OutboxGroupItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxGroupItem {
    pub title: String,
    pub content_text: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmDispatch {
    pub member_name: String,
    pub title: String,
    pub url: String,
    pub collab_members: String,
    pub schedule_message: String,
    pub minutes_until: i64,
    pub is_starting: bool,
    pub is_scheduled: bool,
    pub is_premiere: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmDispatchGroup {
    pub minutes_until: i64,
    pub is_starting: bool,
    pub all_premiere: bool,
    pub entries: Vec<AlarmDispatch>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct XSpaceStarted {
    pub member_name: String,
    pub title: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Celebration {
    pub kind: CelebrationKind,
    pub member_id: i64,
    pub member_name: String,
    pub channel_id: String,
    pub photo: String,
    pub ordinal: i64,
    pub years: i64,
    pub date: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmAdded {
    pub member_name: String,
    pub added: bool,
    pub prefix: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmRemoved {
    pub member_name: String,
    pub removed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmList {
    pub count: i64,
    pub prefix: String,
    pub alarms: Vec<AlarmListEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmListEntry {
    pub member_name: String,
    pub types_label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmCleared {
    pub count: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmbiguousMember {
    pub prefix: String,
    pub command_example: String,
    pub first_name: String,
    pub candidates: Vec<AmbiguousCandidate>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmbiguousCandidate {
    pub index: i64,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Calendar {
    pub year: i64,
    pub month: i64,
    pub count: i64,
    pub days: Vec<CalendarDay>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarDay {
    pub month: i64,
    pub day: i64,
    pub entries: Vec<CalendarEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEntry {
    pub name: String,
    pub is_birthday: bool,
    pub years: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberDirectory {
    pub total: i64,
    pub groups: Vec<DirectoryGroup>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryGroup {
    pub group_name: String,
    pub members: Vec<DirectoryEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryEntry {
    pub primary: String,
    pub secondary: String,
    pub show_both: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub names: Vec<String>,
    pub catchphrase: String,
    pub summary: String,
    pub highlights: Vec<String>,
    pub data_rows: Vec<ProfileRow>,
    pub social_links: Vec<ProfileLink>,
    pub official_url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRow {
    pub label: String,
    pub value: String,
    pub multiline: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileLink {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Help {
    pub prefix: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveStreams {
    pub count: i64,
    pub streams: Vec<LiveStream>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveStream {
    pub channel_name: String,
    pub title: String,
    pub url: String,
    pub elapsed: String,
    pub collab_members: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpcomingStreams {
    pub count: i64,
    pub hours: i64,
    pub streams: Vec<UpcomingStream>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpcomingStream {
    pub channel_name: String,
    pub title: String,
    pub time_info: String,
    pub url: String,
    pub collab_members: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelSchedule {
    pub channel_name: String,
    pub days: i64,
    pub count: i64,
    pub streams: Vec<ScheduleEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleEntry {
    pub is_live: bool,
    pub title: String,
    pub time_info: String,
    pub url: String,
    pub collab_members: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberLookup {
    pub member_name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberNoUpcoming {
    pub member_name: String,
    pub hours: i64,
}

impl Context for OutboxPost {
    const KEYS: &'static [TemplateKey] = &[
        TemplateKey::OutboxVideo,
        TemplateKey::OutboxShorts,
        TemplateKey::OutboxCommunity,
    ];
}

impl Context for OutboxGroup {
    const KEYS: &'static [TemplateKey] = &[
        TemplateKey::OutboxVideoGroup,
        TemplateKey::OutboxShortsGroup,
        TemplateKey::OutboxCommunityGroup,
    ];
}

impl Context for AlarmDispatch {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::AlarmDispatchNotification];
}

impl Context for AlarmDispatchGroup {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::AlarmDispatchNotificationGroup];
}

impl Context for XSpaceStarted {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::XSpaceStarted];
}

impl Context for Celebration {
    const KEYS: &'static [TemplateKey] = &[
        TemplateKey::CelebrationBirthday,
        TemplateKey::CelebrationAnniversary,
    ];
}

impl Context for AlarmAdded {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdAlarmAdded];
}

impl Context for AlarmRemoved {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdAlarmRemoved];
}

impl Context for AlarmList {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdAlarmList];
}

impl Context for AlarmCleared {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdAlarmCleared];
}

impl Context for AmbiguousMember {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdAmbiguousMember];
}

impl Context for Calendar {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdCalendar];
}

impl Context for MemberDirectory {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdMemberDirectory];
}

impl Context for Profile {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdProfile];
}

impl Context for Help {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdHelp];
}

impl Context for LiveStreams {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdLiveStreams];
}

impl Context for UpcomingStreams {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdUpcomingStreams];
}

impl Context for ChannelSchedule {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdChannelSchedule];
}

impl Context for MemberLookup {
    const KEYS: &'static [TemplateKey] = &[
        TemplateKey::CmdMemberNotLive,
        TemplateKey::CmdMemberNotFound,
    ];
}

impl Context for MemberNoUpcoming {
    const KEYS: &'static [TemplateKey] = &[TemplateKey::CmdMemberNoUpcoming];
}

pub(super) fn probes(key: TemplateKey) -> [Value; 2] {
    let empty = sample(key);
    let filled = filled(&empty);
    [empty, filled]
}

fn filled(value: &Value) -> Value {
    match value.kind() {
        ValueKind::Map => {
            let entries = value.try_iter().into_iter().flatten().map(|name| {
                let item = value.get_item(&name).unwrap_or_default();
                (name.to_string(), filled(&item))
            });
            Value::from(entries.collect::<BTreeMap<String, Value>>())
        }
        ValueKind::Seq => value
            .try_iter()
            .into_iter()
            .flatten()
            .map(|item| filled(&item))
            .collect(),
        ValueKind::String => Value::from("x"),
        ValueKind::Bool => Value::from(true),
        ValueKind::Number => Value::from(1),
        _ => value.clone(),
    }
}

fn one<T: Default>() -> Vec<T> {
    vec![T::default()]
}

fn sample(key: TemplateKey) -> Value {
    match key {
        TemplateKey::OutboxVideo | TemplateKey::OutboxShorts | TemplateKey::OutboxCommunity => {
            Value::from(Serde(OutboxPost::default()))
        }
        TemplateKey::OutboxVideoGroup
        | TemplateKey::OutboxShortsGroup
        | TemplateKey::OutboxCommunityGroup => Value::from(Serde(OutboxGroup {
            items: one(),
            ..OutboxGroup::default()
        })),
        TemplateKey::AlarmDispatchNotification => Value::from(Serde(AlarmDispatch::default())),
        TemplateKey::AlarmDispatchNotificationGroup => Value::from(Serde(AlarmDispatchGroup {
            entries: one(),
            ..AlarmDispatchGroup::default()
        })),
        TemplateKey::XSpaceStarted => Value::from(Serde(XSpaceStarted::default())),
        TemplateKey::CelebrationBirthday | TemplateKey::CelebrationAnniversary => {
            Value::from(Serde(Celebration::default()))
        }
        TemplateKey::CmdAlarmAdded => Value::from(Serde(AlarmAdded::default())),
        TemplateKey::CmdAlarmRemoved => Value::from(Serde(AlarmRemoved::default())),
        TemplateKey::CmdAlarmCleared => Value::from(Serde(AlarmCleared::default())),
        TemplateKey::CmdHelp => Value::from(Serde(Help::default())),
        TemplateKey::CmdMemberNotLive | TemplateKey::CmdMemberNotFound => {
            Value::from(Serde(MemberLookup::default()))
        }
        TemplateKey::CmdMemberNoUpcoming => Value::from(Serde(MemberNoUpcoming::default())),
        _ => command_sample(key),
    }
}

fn command_sample(key: TemplateKey) -> Value {
    match key {
        TemplateKey::CmdAlarmList => Value::from(Serde(AlarmList {
            alarms: one(),
            ..AlarmList::default()
        })),
        TemplateKey::CmdAmbiguousMember => Value::from(Serde(AmbiguousMember {
            candidates: one(),
            ..AmbiguousMember::default()
        })),
        TemplateKey::CmdCalendar => Value::from(Serde(Calendar {
            days: vec![CalendarDay {
                entries: one(),
                ..CalendarDay::default()
            }],
            ..Calendar::default()
        })),
        TemplateKey::CmdMemberDirectory => Value::from(Serde(MemberDirectory {
            groups: vec![DirectoryGroup {
                members: one(),
                ..DirectoryGroup::default()
            }],
            ..MemberDirectory::default()
        })),
        TemplateKey::CmdProfile => Value::from(Serde(Profile {
            names: one(),
            highlights: one(),
            data_rows: one(),
            social_links: one(),
            ..Profile::default()
        })),
        TemplateKey::CmdLiveStreams => Value::from(Serde(LiveStreams {
            streams: one(),
            ..LiveStreams::default()
        })),
        TemplateKey::CmdUpcomingStreams => Value::from(Serde(UpcomingStreams {
            streams: one(),
            ..UpcomingStreams::default()
        })),
        _ => Value::from(Serde(ChannelSchedule {
            streams: one(),
            ..ChannelSchedule::default()
        })),
    }
}
