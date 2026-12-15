use std::future::Future;

use bytes::Bytes;
use hololive_shared::template::Format;
use time::OffsetDateTime;

use super::error::{NoticeStageError, SendError};
use super::lookup::LookupContext;
use crate::bot::command;
use crate::bot::formatter::{self, Formatter};
use crate::bot::messaging::ErrorKey;

pub const MAX_MESSAGE_CHARS: usize = 16_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageOptions<'a> {
    pub content_type: Option<&'a str>,
    pub reply_identity: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextFile<'a> {
    pub name: &'a str,
    pub text: &'a str,
    pub reply_identity: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListReply {
    pub title: String,
    pub entries: Vec<ListEntry>,
    pub more_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListSpace {
    pub capacity: usize,
    pub more_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListEntry {
    pub title: String,
    pub description: String,
    pub image_url: String,
    pub link: String,
}

pub trait ReplySink: Send + Sync {
    fn format(&self) -> Format;

    fn supports_images(&self) -> bool {
        true
    }

    fn send_message(
        &self,
        room: &str,
        message: &str,
    ) -> impl Future<Output = Result<(), SendError>> + Send;

    fn send_message_with_identity(
        &self,
        room: &str,
        message: &str,
        reply_identity: Option<&str>,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        let _ = reply_identity;
        self.send_message(room, message)
    }

    fn send_images(
        &self,
        room: &str,
        images: &[Bytes],
        options: ImageOptions<'_>,
    ) -> impl Future<Output = Result<(), SendError>> + Send;

    fn send_text_file(
        &self,
        room: &str,
        file_name: &str,
        text: &str,
    ) -> impl Future<Output = Result<(), SendError>> + Send;

    fn send_text_file_with_options(
        &self,
        room: &str,
        file: TextFile<'_>,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        self.send_text_file(room, file.name, file.text)
    }

    fn list_capacity(&self) -> usize {
        0
    }

    fn send_list(
        &self,
        _room: &str,
        _list: ListReply,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        std::future::ready(Err(SendError::Failed(
            "list replies are not supported by this sink".to_owned(),
        )))
    }
}

#[derive(Clone, Copy)]
pub enum ReplyAttachment<'a> {
    Images(&'a [Bytes], ImageOptions<'a>),
    File(TextFile<'a>),
}

impl ReplyAttachment<'_> {
    pub async fn send(self, sink: &impl ReplySink, room: &str) -> Result<(), SendError> {
        match self {
            Self::Images(images, options) => sink.send_images(room, images, options).await,
            Self::File(file) => sink.send_text_file_with_options(room, file).await,
        }
    }
}

pub struct NoticeReply<'a> {
    pub identity: &'a str,
    pub headline: &'a str,
    pub attachment: ReplyAttachment<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeStage {
    Recorded,
    EarlierPayload,
}

pub trait ScopedReplySink: Send + Sync {
    type Scope<'a>: ReplySink
    where
        Self: 'a;

    fn delivery_scope(&self) -> Self::Scope<'_>;
}

pub trait NoticeStager: Send + Sync {
    fn stage_notice(
        &self,
        room: &str,
        reply: NoticeReply<'_>,
    ) -> impl Future<Output = Result<NoticeStage, NoticeStageError>> + Send;
}

pub struct DispatchContext<'a, R> {
    pub cmd: &'a command::Context,
    pub reply: &'a R,
    pub formatter: &'a Formatter,
    pub now: OffsetDateTime,
}

impl<'a, R: ReplySink> DispatchContext<'a, R> {
    pub fn supports_images(&self) -> bool {
        self.reply.supports_images()
    }

    pub fn list_capacity(&self) -> usize {
        self.reply.list_capacity()
    }

    pub fn list_space(&self, more_path: Option<String>) -> ListSpace {
        ListSpace {
            capacity: self.list_capacity(),
            more_path,
        }
    }

    pub async fn send_list_or<F: Future<Output = String>>(
        &self,
        list: Option<ListReply>,
        text: impl FnOnce() -> F,
    ) -> Result<(), SendError> {
        match list {
            Some(list) => self.reply.send_list(&self.cmd.room, list).await,
            None => self.send_message(&text().await).await,
        }
    }

    pub fn reply(&self) -> formatter::Reply<'a> {
        self.formatter.reply(self.reply.format(), self.now)
    }

    pub async fn send_message(&self, message: &str) -> Result<(), SendError> {
        self.reply.send_message(&self.cmd.room, message).await
    }

    pub async fn send_images(
        &self,
        images: &[Bytes],
        options: ImageOptions<'_>,
    ) -> Result<(), SendError> {
        self.reply
            .send_images(&self.cmd.room, images, options)
            .await
    }

    pub async fn send_text_file(&self, file_name: &str, text: &str) -> Result<(), SendError> {
        self.reply
            .send_text_file(&self.cmd.room, file_name, text)
            .await
    }

    pub async fn send_error(&self, key: ErrorKey) -> Result<(), SendError> {
        send_error(self.reply, self.formatter, &self.cmd.room, key).await
    }

    pub fn lookup<'b, L>(&'b self, service: &'b L) -> LookupContext<'b, L, R> {
        LookupContext {
            lookup: service,
            reply: self.reply,
            formatter: self.formatter,
            room: &self.cmd.room,
            now: self.now,
        }
    }
}

pub async fn send_error<R: ReplySink>(
    reply: &R,
    formatter: &Formatter,
    room: &str,
    key: ErrorKey,
) -> Result<(), SendError> {
    let message = formatter.resolve_error(key);
    if message.is_empty() {
        return Err(SendError::Failed(format!(
            "send error message: message_strings error/{} has no text",
            key.as_str()
        )));
    }
    reply.send_message(room, message).await
}
