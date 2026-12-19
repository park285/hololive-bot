use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use hololive_api_shared::alarmhttp::{self, Advance};
use serde::ser::{Serialize, SerializeMap, Serializer};

const UNKNOWN: &str =
    "alarm worker outcome_unknown: alarm advance minutes application could not be confirmed";
const REJECTED: &str = "alarm worker did not apply alarm advance minutes";
const NOT_CONFIGURED: &str = "alarm service not configured";

#[derive(Debug)]
pub enum Outcome {
    Confirmed(Vec<u16>),
    Rejected(alarmhttp::Error),
    Unknown(alarmhttp::Error),
    NotConfigured,
}

#[derive(Debug)]
pub struct Applied {
    pub requested: u16,
    pub outcome: Outcome,
}

#[derive(Clone, Copy, Debug)]
pub enum ApplyError<'a> {
    NotConfigured,
    Worker(&'a alarmhttp::Error),
}

impl fmt::Display for ApplyError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConfigured => {
                f.write_str("apply alarm advance minutes: alarm service not configured")
            }
            Self::Worker(_) => f.write_str("apply alarm advance minutes"),
        }
    }
}

impl std::error::Error for ApplyError<'_> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NotConfigured => None,
            Self::Worker(source) => Some(*source),
        }
    }
}

impl Applied {
    pub(super) fn new(requested: u16, advance: Advance) -> Self {
        let outcome = match advance {
            Advance::Confirmed(targets) => Outcome::Confirmed(targets),
            Advance::Rejected(error) => Outcome::Rejected(error),
            Advance::Unknown(error) => Outcome::Unknown(error),
        };
        Self { requested, outcome }
    }

    pub const fn applied(&self) -> bool {
        matches!(self.outcome, Outcome::Confirmed(_))
    }

    pub const fn reason(&self) -> Option<&'static str> {
        match self.outcome {
            Outcome::Confirmed(_) => None,
            Outcome::Rejected(_) => Some(REJECTED),
            Outcome::Unknown(_) => Some(UNKNOWN),
            Outcome::NotConfigured => Some(NOT_CONFIGURED),
        }
    }

    pub fn target_minutes(&self) -> &[u16] {
        match &self.outcome {
            Outcome::Confirmed(targets) => targets,
            _ => &[],
        }
    }

    pub const fn error(&self) -> Option<ApplyError<'_>> {
        match &self.outcome {
            Outcome::Confirmed(_) => None,
            Outcome::Rejected(error) | Outcome::Unknown(error) => Some(ApplyError::Worker(error)),
            Outcome::NotConfigured => Some(ApplyError::NotConfigured),
        }
    }
}

impl Serialize for Applied {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let reason = self.reason();
        let targets = self.target_minutes();
        let len = 2 + usize::from(reason.is_some()) + usize::from(!targets.is_empty());
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry("alarm_requested_advance_minutes", &self.requested)?;
        map.serialize_entry("alarm_applied", &self.applied())?;
        if let Some(reason) = reason {
            map.serialize_entry("alarm_reason", reason)?;
        }
        if !targets.is_empty() {
            map.serialize_entry("alarm_target_minutes", targets)?;
        }
        map.end()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Runtime {
    pub alarm_target_minutes: Vec<u16>,
}

impl Serialize for Runtime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let targets = &self.alarm_target_minutes;
        let mut map = serializer.serialize_map(Some(usize::from(!targets.is_empty())))?;
        if !targets.is_empty() {
            map.serialize_entry("alarm_target_minutes", targets)?;
        }
        map.end()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Applier {
    alarm: Option<Arc<alarmhttp::Client>>,
}

impl Applier {
    pub const fn new(alarm: Option<Arc<alarmhttp::Client>>) -> Self {
        Self { alarm }
    }

    pub async fn apply(&self, minutes: u16, deadline: Instant) -> Applied {
        match &self.alarm {
            Some(alarm) => Applied::new(minutes, alarm.advance(minutes, deadline).await),
            None => Applied {
                requested: minutes,
                outcome: Outcome::NotConfigured,
            },
        }
    }

    pub fn runtime(&self) -> Runtime {
        Runtime {
            alarm_target_minutes: self
                .alarm
                .as_ref()
                .map_or_else(Vec::new, |alarm| alarm.target_minutes()),
        }
    }
}
