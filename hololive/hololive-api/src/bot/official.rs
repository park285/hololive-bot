mod delivery;
mod gateway;
mod images;
mod ingress;
mod reply;
#[cfg(test)]
mod tests;

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kakaotalk_bot::event::MessageCreateEvent;
use kakaotalk_bot::model::{CallbackToken, TokenError};
use serde::{Deserialize, Serialize};

use crate::bot::command::Command;
use crate::bot::durability::{MESSAGE_IDENTITY_PREFIX, message_identity};

pub use delivery::{Delivery, classify, deliver};
pub use gateway::Gateway;
pub use images::{IMAGE_PATH_PREFIX, ImageHost, image_url, parse_image_path};
pub use ingress::InboxSink;
pub use reply::{
    CallbackReply, IMAGE_ALT_TEXT, Item, ReplyBuffer, ReplyBuildError, UNSUPPORTED_NOTICE,
    components,
};

const KEY_PREFIX: &str = "kakao:";

pub fn room_id(group_key: &str) -> String {
    format!("{KEY_PREFIX}{group_key}")
}

pub fn is_room(room_id: &str) -> bool {
    room_id.starts_with(KEY_PREFIX)
}

pub fn is_message_identity(identity: &str) -> bool {
    identity
        .strip_prefix(MESSAGE_IDENTITY_PREFIX)
        .is_some_and(|key| key.starts_with(KEY_PREFIX))
}

pub const fn supports(command: &Command) -> bool {
    !matches!(
        command,
        Command::AlarmAdd(_)
            | Command::AlarmRemove(_)
            | Command::AlarmList
            | Command::AlarmClear
            | Command::AlarmInvalid
            | Command::EventGrade(_)
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: i64,
    pub content: String,
    pub group_key: String,
    pub user_key: String,
    #[serde(default)]
    pub channel_chatroom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback: Option<Callback>,
}

impl Message {
    pub fn from_event(event: MessageCreateEvent) -> Self {
        Self {
            id: event.id,
            callback: event.callback_token.as_ref().map(Callback::from_token),
            content: event.content,
            group_key: event.bot_group_key.into_inner(),
            user_key: event.bot_user_key.into_inner(),
            channel_chatroom: event.is_channel_chatroom,
        }
    }

    pub fn key(&self) -> String {
        format!("{KEY_PREFIX}{}", self.id)
    }

    pub fn identity(&self) -> String {
        message_identity(&self.key())
    }

    pub fn room_id(&self) -> String {
        room_id(&self.group_key)
    }

    pub fn user_id(&self) -> String {
        format!("{KEY_PREFIX}{}", self.user_key)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Callback {
    pub token: String,
    pub received_at_ms: u64,
}

impl Callback {
    pub fn from_token(token: &CallbackToken) -> Self {
        let received_at_ms = token
            .received_at()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
            });
        Self {
            token: token.expose().to_owned(),
            received_at_ms,
        }
    }

    pub fn restore(&self) -> Result<CallbackToken, TokenError> {
        let received_at = UNIX_EPOCH
            .checked_add(Duration::from_millis(self.received_at_ms))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        CallbackToken::restore(self.token.clone(), received_at)
    }
}

impl fmt::Debug for Callback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Callback")
            .field("token", &"[REDACTED]")
            .field("received_at_ms", &self.received_at_ms)
            .finish()
    }
}
