use std::borrow::Cow;
use std::collections::HashSet;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde::{Deserialize, Serialize};

use super::AlarmKind;

#[cfg(test)]
mod tests;

pub const SUBSCRIBE_PATH: &str = "/internal/alarm/add";
pub const UNSUBSCRIBE_PATH: &str = "/internal/alarm/remove";
pub const CLEAR_PATH: &str = "/internal/alarm/clear";
pub const ADVANCE_PATH: &str = "/internal/alarm/settings";
pub const ROOM_NAME_PATH: &str = "/internal/alarm/room-name";
pub const ENTRIES_PATH: &str = "/internal/alarm/keys";
pub const ENTRY_PAGE_PATH: &str = "/internal/alarm/keys/page";
pub const COUNT_PATH: &str = "/internal/alarm/count";
pub const BODY_LIMIT: u64 = 4096;
pub const MAX_CHANNEL_ID_LENGTH: usize = 64;
pub const MAX_ENTRY_PAGE_SIZE: u16 = 200;

const ROOM_PREFIX: &str = "/internal/alarm/room/";
const ROOM_VIEW_SUFFIX: &str = "/view";
const CHANNEL_PREFIX: &str = "/internal/alarm/channel/";
const LIVE_ROOMS_SUFFIX: &str = "/live-rooms";
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

pub fn room_view_path(room_id: &str) -> String {
    format!(
        "{ROOM_PREFIX}{}{ROOM_VIEW_SUFFIX}",
        utf8_percent_encode(room_id, SEGMENT)
    )
}

pub fn room_view_target(path: &str) -> Option<String> {
    segment(path, ROOM_PREFIX, ROOM_VIEW_SUFFIX)
}

pub fn live_rooms_path(channel_id: &str) -> String {
    format!(
        "{CHANNEL_PREFIX}{}{LIVE_ROOMS_SUFFIX}",
        utf8_percent_encode(channel_id, SEGMENT)
    )
}

pub fn live_rooms_target(path: &str) -> Option<String> {
    segment(path, CHANNEL_PREFIX, LIVE_ROOMS_SUFFIX)
}

fn segment(path: &str, prefix: &str, suffix: &str) -> Option<String> {
    let encoded = path.strip_prefix(prefix)?.strip_suffix(suffix)?;
    if encoded.is_empty() || encoded.contains('/') {
        return None;
    }
    percent_decode_str(encoded)
        .decode_utf8()
        .ok()
        .map(Cow::into_owned)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscribe {
    pub room_id: String,
    pub channel_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alarm_types: Vec<AlarmKind>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub room_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unsubscribe {
    pub room_id: String,
    pub channel_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alarm_types: Vec<AlarmKind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClearRoom {
    pub room_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomName {
    pub room_id: String,
    pub room_name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdvanceMinutes {
    pub minutes: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscribed {
    pub added: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unsubscribed {
    pub removed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cleared {
    pub deleted: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryCount {
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetMinutes {
    pub target_minutes: Vec<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomSubscription {
    pub channel_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host_id: String,
    pub member_name: String,
    pub alarm_types: Vec<AlarmKind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub room_id: String,
    pub room_name: String,
    pub channel_id: String,
    pub member_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryCursor {
    pub room_id: String,
    pub channel_id: String,
}

impl EntryCursor {
    fn valid(&self) -> bool {
        valid_key(&self.room_id, &self.channel_id)
    }

    fn matches(&self, entry: &Entry) -> bool {
        self.room_id == entry.room_id && self.channel_id == entry.channel_id
    }
}

fn valid_key(room: &str, channel: &str) -> bool {
    !room.trim().is_empty()
        && !room.contains('\0')
        && room.chars().count() <= super::MAX_ROOM_ID_LENGTH
        && !channel.trim().is_empty()
        && !channel.contains('\0')
        && channel.chars().count() <= MAX_CHANNEL_ID_LENGTH
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryPageRequest {
    pub limit: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<EntryCursor>,
}

impl EntryPageRequest {
    pub fn valid(&self) -> bool {
        (1..=MAX_ENTRY_PAGE_SIZE).contains(&self.limit)
            && self.after.as_ref().is_none_or(EntryCursor::valid)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryPage {
    pub entries: Vec<Entry>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub next: Option<EntryCursor>,
}

impl EntryPage {
    pub fn valid_for(&self, request: &EntryPageRequest) -> bool {
        let limit = usize::from(request.limit);
        if !request.valid() || self.entries.len() > limit {
            return false;
        }
        let mut seen = HashSet::with_capacity(self.entries.len() + 1);
        if let Some(previous) = &request.after {
            seen.insert((&previous.room_id, &previous.channel_id));
        }
        for entry in &self.entries {
            if !valid_key(&entry.room_id, &entry.channel_id)
                || !seen.insert((&entry.room_id, &entry.channel_id))
            {
                return false;
            }
        }
        self.next.as_ref().is_none_or(|cursor| {
            self.entries.len() == limit
                && self
                    .entries
                    .last()
                    .is_some_and(|entry| cursor.matches(entry))
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveRooms {
    pub room_ids: Vec<String>,
}
