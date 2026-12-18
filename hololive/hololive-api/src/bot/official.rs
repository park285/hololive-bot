mod delivery;
mod gateway;
mod images;
mod ingress;
mod reply;
#[cfg(test)]
mod tests;

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_bot_durability::durability::{MESSAGE_IDENTITY_PREFIX, message_identity};
use hololive_shared::kakaobot::ROOM_PREFIX;
use kakaotalk_bot::event::MessageCreateEvent;
use kakaotalk_bot::model::{CallbackToken, TokenError};
use serde::{Deserialize, Serialize};

pub use delivery::{Delivery, classify, deliver};
pub use gateway::Gateway;
pub use images::{IMAGE_PATH_PREFIX, ImageHost, image_url, parse_image_path};
pub use ingress::InboxSink;
pub use reply::{
    CallbackReply, IMAGE_ALT_TEXT, Item, PushReply, ReplyBuffer, ReplyBuildError,
    UNSUPPORTED_NOTICE, components,
};

pub use hololive_shared::kakaobot::{is_room, room_id};

pub fn is_message_identity(identity: &str) -> bool {
    identity
        .strip_prefix(MESSAGE_IDENTITY_PREFIX)
        .is_some_and(is_room)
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
        format!("{ROOM_PREFIX}{}", self.id)
    }

    pub fn identity(&self) -> String {
        message_identity(&self.key())
    }

    pub fn room_id(&self) -> String {
        room_id(&self.group_key)
    }

    pub fn user_id(&self) -> String {
        format!("{ROOM_PREFIX}{}", self.user_key)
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
