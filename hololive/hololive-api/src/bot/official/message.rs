use hololive_bot_durability::durability::{MESSAGE_IDENTITY_PREFIX, message_identity};
use hololive_shared::kakaobot::{ROOM_PREFIX, is_room, room_id};
use kakaotalk_bot::event::MessageCreateEvent;
use serde::{Deserialize, Serialize};

use super::callback::Callback;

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
