use std::borrow::Cow;

use std::str::FromStr;

use hololive_shared::rfc3339::Timestamp;
use serde::{Deserialize, Serialize};
use thiserror::Error;

mod kind;
mod room;
pub mod subscription;
#[cfg(test)]
mod tests;

pub use kind::{AlarmKind, CelebrationKind, ParseCelebrationKindError};
pub use room::{MAX_ROOM_ID_LENGTH, MAX_ROOM_NAME_LENGTH, RoomNameError, normalize_room_name};

pub const EVENT_GRADE_PATH: &str = "/internal/alarm/event-grade";
pub const EVENT_GRADE_BODY_LIMIT: u64 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GradeRegion {
    Jp,
    Us,
    As,
}

impl GradeRegion {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Jp => "jp",
            Self::Us => "us",
            Self::As => "as",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventGradeRequest {
    #[serde(default)]
    pub room_id: String,
    #[serde(default)]
    pub user_id: String,
    pub region: GradeRegion,
    #[serde(default)]
    pub score: i64,
}

impl EventGradeRequest {
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        hololive_shared::strictjson::decode::<Self>(bytes)
            .ok()
            .filter(Self::valid)
    }

    pub fn valid(&self) -> bool {
        self.score > 0 && grade_identity(&self.room_id) && grade_identity(&self.user_id)
    }
}

fn grade_identity(text: &str) -> bool {
    (1..=100).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EventType {
    Normal,
    Relay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown alarm event type")]
pub struct ParseEventTypeError;

impl FromStr for EventType {
    type Err = ParseEventTypeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "normal" => Ok(Self::Normal),
            "relay" => Ok(Self::Relay),
            _ => Err(ParseEventTypeError),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub event_type: EventType,
    pub ends_at: Timestamp,
    pub reveals_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventGradeResponse {
    Registered { region: GradeRegion, window: Window },
    Unavailable { region: GradeRegion },
}

#[derive(Serialize)]
struct Wire {
    status: &'static str,
    region: GradeRegion,
    #[serde(skip_serializing_if = "Option::is_none")]
    event_type: Option<EventType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ends_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reveals_at: Option<Timestamp>,
}

impl Serialize for EventGradeResponse {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = match *self {
            Self::Registered { region, window } => Wire {
                status: "registered",
                region,
                event_type: Some(window.event_type),
                ends_at: Some(window.ends_at),
                reveals_at: Some(window.reveals_at),
            },
            Self::Unavailable { region } => Wire {
                status: "unavailable",
                region,
                event_type: None,
                ends_at: None,
                reveals_at: None,
            },
        };
        wire.serialize(serializer)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Envelope<'a, T> {
    pub success: bool,
    #[serde(default, borrow, skip_serializing_if = "blank")]
    pub error: Cow<'a, str>,
    #[serde(default, borrow, skip_serializing_if = "blank")]
    pub message: Cow<'a, str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
}

#[expect(
    clippy::ptr_arg,
    reason = "serde skip_serializing_if passes the field itself by reference"
)]
fn blank(text: &Cow<'_, str>) -> bool {
    text.is_empty()
}

impl<T> Envelope<'_, T> {
    pub const fn ok(data: T) -> Self {
        Self {
            success: true,
            error: Cow::Borrowed(""),
            message: Cow::Borrowed(""),
            data: Some(data),
        }
    }
}

impl<'a> Envelope<'a, ()> {
    pub const fn failure(error: &'a str, message: &'a str) -> Self {
        Self {
            success: false,
            error: Cow::Borrowed(error),
            message: Cow::Borrowed(message),
            data: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GradeEnvelope {
    success: bool,
    #[serde(default, rename = "error")]
    _error: String,
    #[serde(default, rename = "message")]
    _message: String,
    #[serde(default)]
    data: Option<GradeWire>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GradeWire {
    status: String,
    region: GradeRegion,
    #[serde(default)]
    event_type: String,
    #[serde(default)]
    ends_at: Option<Timestamp>,
    #[serde(default)]
    reveals_at: Option<Timestamp>,
}

impl EventGradeResponse {
    pub fn decode(bytes: &[u8], region: GradeRegion) -> Option<Self> {
        let envelope: GradeEnvelope = hololive_shared::strictjson::decode(bytes).ok()?;
        let wire = envelope.data.filter(|_| envelope.success)?;
        if wire.region != region {
            return None;
        }
        let zero = |at: Option<Timestamp>| at.is_none_or(|at| at == Timestamp::default());
        match wire.status.as_str() {
            "unavailable"
                if wire.event_type.is_empty() && zero(wire.ends_at) && zero(wire.reveals_at) =>
            {
                Some(Self::Unavailable { region })
            }
            "registered" => {
                let event_type = wire.event_type.parse().ok()?;
                let ends_at = wire.ends_at.filter(|at| !zero(Some(*at)))?;
                let reveals_at = wire.reveals_at?;
                (reveals_at.get() >= ends_at.get()).then_some(Self::Registered {
                    region,
                    window: Window {
                        event_type,
                        ends_at,
                        reveals_at,
                    },
                })
            }
            _ => None,
        }
    }
}
