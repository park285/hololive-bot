use std::future::Future;
use std::sync::Arc;

use hololive_api_shared::acl;
use hololive_bot_commands::command::{Command, Context as CommandContext};
use hololive_bot_commands::messaging::Adapter;
use hololive_shared::privacylog;
use hololive_store::kakaoroom::{Catalog, RoomLister};
use iris_client::webhook::{MESSAGE_TYPE_TEXT, Message};

use crate::bot::official;

pub trait RoomAccess: Send + Sync {
    fn is_room_allowed(&self, chat_id: &str) -> bool;
}

impl RoomAccess for Arc<acl::Acl> {
    fn is_room_allowed(&self, chat_id: &str) -> bool {
        acl::Acl::is_room_allowed(self, chat_id)
    }
}

pub trait RoomObserver: Send + Sync {
    fn observe(
        &self,
        room_id: &str,
        room_type: &str,
        room_link_id: &str,
    ) -> impl Future<Output = ()> + Send;
}

impl<L: RoomLister> RoomObserver for Arc<Catalog<L>> {
    fn observe(
        &self,
        room_id: &str,
        room_type: &str,
        room_link_id: &str,
    ) -> impl Future<Output = ()> + Send {
        Catalog::observe(self, room_id, room_type, room_link_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedCommand {
    pub context: CommandContext,
    pub command: Command,
    pub room_type: String,
    pub room_link_id: String,
}

pub struct MessageIngress<A, O> {
    adapter: Adapter,
    acl: A,
    self_sender: String,
    observer: Option<O>,
}

impl<A, O> MessageIngress<A, O>
where
    A: RoomAccess,
    O: RoomObserver,
{
    pub fn new(adapter: Adapter, acl: A, self_sender: &str, observer: Option<O>) -> Self {
        Self {
            adapter,
            acl,
            self_sender: self_sender.trim().to_lowercase(),
            observer,
        }
    }

    pub fn accepts(&self, message: &Message) -> bool {
        self.preflight(message).is_some()
    }

    pub async fn prepare(&self, message: &Message) -> Option<PreparedCommand> {
        let sender = self.preflight(message)?;
        if let Some(observer) = &self.observer {
            observer
                .observe(
                    &message.room,
                    &message.json.room_type,
                    &message.json.room_link_id,
                )
                .await;
        }
        let parsed = self.adapter.parse_message(message);
        if matches!(parsed.command, Command::Unknown) {
            tracing::trace!(
                chat_id = %privacylog::pseudonym(&message.room),
                sender_id = %privacylog::pseudonym(sender),
                message_chars = parsed.raw_message.chars().count(),
                "ignoring unknown or non-command message"
            );
            return None;
        }
        let user_id = message.json.user_id.trim();
        if user_id.is_empty() {
            tracing::warn!(
                chat_id = %privacylog::pseudonym(&message.room),
                sender_id = %privacylog::pseudonym(sender),
                "ignoring command without a stable user id"
            );
            return None;
        }
        Some(PreparedCommand {
            context: CommandContext {
                room: message.room.clone(),
                thread_id: message
                    .json
                    .thread_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned),
                user_id: user_id.to_owned(),
                user_name: sender.to_owned(),
                message: parsed.raw_message,
                message_id: message.json.message_id.clone(),
            },
            command: parsed.command,
            room_type: message.json.room_type.trim().to_owned(),
            room_link_id: message.json.room_link_id.trim().to_owned(),
        })
    }

    pub async fn prepare_official(&self, message: &official::Message) -> PreparedCommand {
        let room = message.room_id();
        if let Some(observer) = &self.observer {
            observer.observe(&room, "", "").await;
        }
        let parsed = self.adapter.parse_addressed(&message.content);
        PreparedCommand {
            context: CommandContext {
                room,
                thread_id: None,
                user_id: message.user_id(),
                user_name: String::new(),
                message: parsed.raw_message,
                message_id: message.key(),
            },
            command: parsed.command,
            room_type: String::new(),
            room_link_id: String::new(),
        }
    }

    fn preflight<'a>(&self, message: &'a Message) -> Option<&'a str> {
        let message_type = message.json.message_type.as_str();
        if !message_type.is_empty() && message_type != MESSAGE_TYPE_TEXT {
            return None;
        }
        let sender = message.sender.as_deref().unwrap_or("");
        if !self.self_sender.is_empty() && sender.trim().to_lowercase() == self.self_sender {
            return None;
        }
        if !self.acl.is_room_allowed(&message.room) {
            return None;
        }
        Some(sender)
    }
}
