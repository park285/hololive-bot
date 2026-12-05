use serde::{Deserialize, Serialize};

use crate::rfc3339::Timestamp;

mod kind;
pub mod subscription;
#[cfg(test)]
mod tests;

pub use kind::{AlarmKind, CelebrationKind};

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

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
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
        crate::strictjson::decode::<Self>(bytes)
            .ok()
            .filter(Self::valid)
    }

    fn valid(&self) -> bool {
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

impl EventType {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "normal" => Some(Self::Normal),
            "relay" => Some(Self::Relay),
            _ => None,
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

#[derive(Serialize)]
pub struct Envelope<'a, T> {
    pub success: bool,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub error: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
}

impl<T> Envelope<'_, T> {
    pub const fn ok(data: T) -> Self {
        Self {
            success: true,
            error: "",
            message: "",
            data: Some(data),
        }
    }
}

impl<'a> Envelope<'a, ()> {
    pub const fn failure(error: &'a str, message: &'a str) -> Self {
        Self {
            success: false,
            error,
            message,
            data: None,
        }
    }
}
