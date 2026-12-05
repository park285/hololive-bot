use std::fmt;

use hololive_shared::contracts::alarm::AlarmKind;
use hololive_shared::rfc3339::Timestamp;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use super::hex;

#[cfg(test)]
mod tests;

const VERSION: u8 = 1;
const LIVE_STATUS: &str = "live";
const TITLE_LIMIT: usize = 2048;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Channel {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub english_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub photo: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub twitter: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub org: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub suborg: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub group: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stream {
    pub id: String,
    pub title: String,
    pub channel_id: String,
    pub channel_name: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_scheduled: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_actual: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub thumbnail: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub link: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub topic_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<Channel>,
    pub is_premiere: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub collabo_talent_names: Vec<String>,
}

impl Stream {
    pub fn is_live(&self) -> bool {
        self.status == LIVE_STATUS
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Broadcast {
    pub channel: Option<Channel>,
    pub stream: Option<Stream>,
    pub minutes_until: i64,
    pub schedule_change_message: String,
    pub schedule_change_previous_start: String,
}

impl Broadcast {
    pub fn is_starting(&self) -> bool {
        self.minutes_until <= 0
            || self
                .stream
                .as_ref()
                .is_some_and(|stream| stream.is_live() || stream.start_actual.is_some())
    }

    pub fn is_live_catchup(&self) -> bool {
        self.minutes_until > 0 && self.is_starting()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CelebrationKind {
    Birthday,
    Anniversary,
}

impl CelebrationKind {
    pub const fn alarm(self) -> AlarmKind {
        match self {
            Self::Birthday => AlarmKind::Birthday,
            Self::Anniversary => AlarmKind::Anniversary,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Birthday => "birthday",
            Self::Anniversary => "anniversary",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Celebration {
    pub kind: CelebrationKind,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub member_id: i64,
    pub member_name: String,
    pub channel_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub photo: String,
    pub ordinal: i64,
    pub years: i64,
    pub date: String,
}

impl Celebration {
    pub fn identity(&self) -> String {
        format!(
            "{}:member-{}:{}",
            self.kind.label(),
            self.member_id,
            self.date
        )
    }

    fn channel(&self) -> Channel {
        Channel {
            id: self.channel_id.clone(),
            name: self.member_name.clone(),
            ..Channel::default()
        }
    }

    const fn valid(&self) -> bool {
        self.member_id > 0 && !self.date.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct XSpace {
    pub space_id: String,
    pub creator_id: String,
    pub channel_id: String,
    pub title: String,
    pub started_at: Timestamp,
}

impl XSpace {
    pub fn url(&self) -> String {
        format!("https://x.com/i/spaces/{}", self.space_id)
    }

    fn valid(&self) -> bool {
        identifier(&self.space_id, 64, |c| c.is_ascii_alphanumeric())
            && identifier(&self.creator_id, 20, |c| c.is_ascii_digit())
            && identifier(&self.channel_id, 64, |c| {
                c.is_ascii_alphanumeric() || c == '_' || c == '-'
            })
            && self.title.len() <= TITLE_LIMIT
            && !self.title.chars().any(char::is_control)
            && !self.started_at.is_zero()
    }
}

fn identifier(value: &str, limit: usize, allowed: impl Fn(char) -> bool) -> bool {
    (1..=limit).contains(&value.len()) && value.chars().all(allowed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Region {
    Jp,
    Us,
    As,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Top(u32),
    Outside,
    Boundary,
    Unavailable,
}

impl Outcome {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "outside" => Some(Self::Outside),
            "boundary" => Some(Self::Boundary),
            "unavailable" => Some(Self::Unavailable),
            _ => {
                let rank = text.strip_prefix("top")?;
                let parsed = rank.parse::<u32>().ok()?;
                (parsed > 0 && i32::try_from(parsed).is_ok() && parsed.to_string() == rank)
                    .then_some(Self::Top(parsed))
            }
        }
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Top(rank) => write!(f, "top{rank}"),
            Self::Outside => f.write_str("outside"),
            Self::Boundary => f.write_str("boundary"),
            Self::Unavailable => f.write_str("unavailable"),
        }
    }
}

impl Serialize for Outcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Outcome {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text)
            .ok_or_else(|| D::Error::custom(format!("invalid event grade outcome {text:?}")))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventGrade {
    pub request_id: i64,
    pub region: Region,
    pub score: i64,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Broadcast(Box<Broadcast>),
    Celebration(Celebration),
    XSpace(XSpace),
    EventGrade(EventGrade),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payload {
    pub json: Vec<u8>,
    pub hash: String,
}

impl Event {
    pub const fn alarm(&self) -> AlarmKind {
        match self {
            Self::Broadcast(_) | Self::XSpace(_) => AlarmKind::Live,
            Self::Celebration(celebration) => celebration.kind.alarm(),
            Self::EventGrade(_) => AlarmKind::EventGrade,
        }
    }

    pub fn payload(&self) -> Payload {
        let json = serde_json::to_vec(self).expect("event payload is plain data");
        let hash = hex(&Sha256::digest(&json));
        Payload { json, hash }
    }

    pub fn decode(json: &[u8]) -> serde_json::Result<Self> {
        serde_json::from_slice(json)
    }

    const fn source_kind(&self) -> Option<&'static str> {
        match self {
            Self::Broadcast(_) => None,
            Self::Celebration(_) => Some("celebration"),
            Self::XSpace(_) => Some("x_space"),
            Self::EventGrade(_) => Some("event_grade"),
        }
    }
}

#[derive(Serialize)]
struct WireOut<'a> {
    notification: NotificationOut<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    celebration: Option<&'a Celebration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    x_space: Option<&'a XSpace>,
    #[serde(skip_serializing_if = "Option::is_none")]
    event_grade: Option<&'a EventGrade>,
    version: u8,
}

#[derive(Serialize)]
struct NotificationOut<'a> {
    alarm_type: AlarmKind,
    channel: Option<&'a Channel>,
    stream: Option<&'a Stream>,
    minutes_until: i64,
    #[serde(skip_serializing_if = "str::is_empty")]
    schedule_change_message: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    schedule_change_previous_start: &'a str,
}

impl<'a> NotificationOut<'a> {
    const fn bare(alarm_type: AlarmKind) -> Self {
        Self {
            alarm_type,
            channel: None,
            stream: None,
            minutes_until: 0,
            schedule_change_message: "",
            schedule_change_previous_start: "",
        }
    }

    fn broadcast(broadcast: &'a Broadcast) -> Self {
        Self {
            alarm_type: AlarmKind::Live,
            channel: broadcast.channel.as_ref(),
            stream: broadcast.stream.as_ref(),
            minutes_until: broadcast.minutes_until,
            schedule_change_message: &broadcast.schedule_change_message,
            schedule_change_previous_start: &broadcast.schedule_change_previous_start,
        }
    }
}

impl Serialize for Event {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let celebration_channel;
        let mut wire = WireOut {
            notification: NotificationOut::bare(self.alarm()),
            source_kind: self.source_kind(),
            celebration: None,
            x_space: None,
            event_grade: None,
            version: VERSION,
        };
        match self {
            Self::Broadcast(broadcast) => wire.notification = NotificationOut::broadcast(broadcast),
            Self::Celebration(celebration) => {
                celebration_channel = celebration.channel();
                wire.notification.channel = Some(&celebration_channel);
                wire.celebration = Some(celebration);
            }
            Self::XSpace(space) => wire.x_space = Some(space),
            Self::EventGrade(grade) => wire.event_grade = Some(grade),
        }
        wire.serialize(serializer)
    }
}

#[derive(Deserialize)]
struct WireIn {
    notification: NotificationIn,
    #[serde(default)]
    source_kind: String,
    celebration: Option<Celebration>,
    x_space: Option<XSpace>,
    event_grade: Option<EventGrade>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NotificationIn {
    alarm_type: Option<AlarmKind>,
    channel: Option<Channel>,
    stream: Option<Stream>,
    minutes_until: i64,
    schedule_change_message: String,
    schedule_change_previous_start: String,
}

impl<'de> Deserialize<'de> for Event {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = WireIn::deserialize(deserializer)?;
        Self::try_from(wire).map_err(D::Error::custom)
    }
}

impl TryFrom<WireIn> for Event {
    type Error = &'static str;

    fn try_from(wire: WireIn) -> Result<Self, Self::Error> {
        let alarm = wire
            .notification
            .alarm_type
            .ok_or("dispatch payload has no alarm type")?;
        let bare = wire.notification.channel.is_none() && wire.notification.stream.is_none();
        match (wire.source_kind.as_str(), alarm) {
            ("", AlarmKind::Live) => Ok(Self::Broadcast(Box::new(Broadcast {
                channel: wire.notification.channel,
                stream: wire.notification.stream,
                minutes_until: wire.notification.minutes_until,
                schedule_change_message: wire.notification.schedule_change_message,
                schedule_change_previous_start: wire.notification.schedule_change_previous_start,
            }))),
            ("celebration", AlarmKind::Birthday | AlarmKind::Anniversary) => wire
                .celebration
                .filter(Celebration::valid)
                .map(Self::Celebration)
                .ok_or("celebration dispatch payload is invalid"),
            ("x_space", AlarmKind::Live) if bare && wire.celebration.is_none() => wire
                .x_space
                .filter(XSpace::valid)
                .map(Self::XSpace)
                .ok_or("x space dispatch payload is invalid"),
            ("event_grade", AlarmKind::EventGrade) => wire
                .event_grade
                .filter(|grade| grade.request_id > 0 && grade.score > 0)
                .map(Self::EventGrade)
                .ok_or("event grade dispatch payload is invalid"),
            _ => Err("dispatch payload source and alarm type disagree"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeliveryContext {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<String>,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip predicates receive the field by reference"
)]
const fn is_zero(value: &i64) -> bool {
    *value == 0
}
