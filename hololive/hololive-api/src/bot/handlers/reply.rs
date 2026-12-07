use std::future::Future;

use bytes::Bytes;
use hololive_shared::template::Format;
use time::OffsetDateTime;

use super::error::SendError;
use super::lookup::LookupContext;
use crate::bot::command;
use crate::bot::formatter::{self, Formatter};
use crate::bot::messaging::ErrorKey;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageOptions<'a> {
    pub content_type: Option<&'a str>,
    pub reply_identity: Option<&'a str>,
}

pub trait ReplySink: Send + Sync {
    fn format(&self) -> Format;

    fn send_message(
        &self,
        room: &str,
        message: &str,
    ) -> impl Future<Output = Result<(), SendError>> + Send;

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
}

pub struct DispatchContext<'a, R> {
    pub cmd: &'a command::Context,
    pub reply: &'a R,
    pub formatter: &'a Formatter,
    pub now: OffsetDateTime,
}

impl<'a, R: ReplySink> DispatchContext<'a, R> {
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
    reply.send_message(room, message).await
}
