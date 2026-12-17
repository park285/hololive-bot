use std::sync::Arc;

use bytes::Bytes;
use hololive_bot_commands::handlers::{
    ImageOptions, NoticeReply, NoticeStage, NoticeStageError, NoticeStager, ReplyAttachment,
    ReplySink, ScopedReplySink, SendError, TextFile,
};
use hololive_bot_durability::durability::{ReplyInsertOutcome, ReplyOutboxEntry};
use hololive_shared::template::Format;

use super::entries::{empty_reply, images_entry, push_entry, text_entry, text_file_entry};
use super::{
    COMMAND_TIMEOUT, EmissionSpec, NoticeOutboxWriter, OrdinalTracker, OutboxTransport,
    ReplyOutboxWriter, RoomChatLookup,
};
use crate::bot::official::{self, ImageHost, PushReply, ReplyBuffer};

pub struct NoticeReplySink<W, L> {
    transport: Arc<OutboxTransport<W, L>>,
    official_images: Option<Arc<ImageHost>>,
}

impl<W, L> NoticeReplySink<W, L> {
    pub const fn new(transport: Arc<OutboxTransport<W, L>>) -> Self {
        Self {
            transport,
            official_images: None,
        }
    }

    #[must_use]
    pub fn with_official_images(mut self, images: Option<Arc<ImageHost>>) -> Self {
        self.official_images = images;
        self
    }
}

impl<W, L> ScopedReplySink for NoticeReplySink<W, L>
where
    W: ReplyOutboxWriter,
    L: RoomChatLookup,
{
    type Scope<'a>
        = NoticeReplyScope<'a, W, L>
    where
        Self: 'a;

    fn delivery_scope(&self) -> Self::Scope<'_> {
        NoticeReplyScope {
            sink: self,
            ordinals: OrdinalTracker::default(),
        }
    }
}

impl<W: NoticeOutboxWriter, L: RoomChatLookup> NoticeStager for NoticeReplySink<W, L> {
    async fn stage_notice(
        &self,
        room: &str,
        reply: NoticeReply<'_>,
    ) -> Result<NoticeStage, NoticeStageError> {
        let entries = [
            self.message_entry(room, (reply.identity, 0), reply.headline)
                .await?,
            self.attachment_entry(room, (reply.identity, 1), reply.attachment)
                .await?,
        ];
        let outcomes =
            tokio::time::timeout(COMMAND_TIMEOUT, self.transport.writer.record_pair(&entries))
                .await?
                .map_err(|error| NoticeStageError::Record(Box::new(error)))?;
        Ok(if outcomes.contains(&ReplyInsertOutcome::PayloadDiverged) {
            NoticeStage::EarlierPayload
        } else {
            NoticeStage::Recorded
        })
    }
}

pub struct NoticeReplyScope<'a, W, L> {
    sink: &'a NoticeReplySink<W, L>,
    ordinals: OrdinalTracker,
}

impl<W, L> NoticeReplyScope<'_, W, L> {
    fn require_identity<'b>(
        &self,
        reply_identity: Option<&'b str>,
    ) -> Result<(&'b str, u64), SendError> {
        let identity = reply_identity
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| SendError::Failed("reply identity is not configured".to_owned()))?;
        Ok((identity, self.ordinals.next(identity)))
    }
}

impl<W: Sync, L: RoomChatLookup> NoticeReplySink<W, L> {
    fn official_buffer(&self, room: &str) -> ReplyBuffer {
        ReplyBuffer::new(room, self.official_images.clone())
    }

    fn official_entry(
        room: &str,
        slot: (&str, u64),
        buffer: ReplyBuffer,
    ) -> Result<ReplyOutboxEntry, SendError> {
        let reply = PushReply::build(buffer.into_components(false))
            .map_err(|error| SendError::Failed(format!("build kakao push reply: {error}")))?;
        push_entry(room, slot, &reply)
    }

    async fn message_entry(
        &self,
        room: &str,
        slot: (&str, u64),
        message: &str,
    ) -> Result<ReplyOutboxEntry, SendError> {
        if official::is_room(room) {
            let buffer = self.official_buffer(room);
            buffer.send_message(room, message).await?;
            return Self::official_entry(room, slot, buffer);
        }
        text_entry(EmissionSpec {
            room,
            identity: slot.0,
            ordinal: slot.1,
            format: self.transport.reply_format(room, None).await,
            reply: empty_reply("", message),
        })
    }

    async fn attachment_entry(
        &self,
        room: &str,
        slot: (&str, u64),
        attachment: ReplyAttachment<'_>,
    ) -> Result<ReplyOutboxEntry, SendError> {
        if official::is_room(room) {
            let buffer = self.official_buffer(room);
            attachment.send(&buffer, room).await?;
            return Self::official_entry(room, slot, buffer);
        }
        let mut spec = EmissionSpec {
            room,
            identity: slot.0,
            ordinal: slot.1,
            format: Format::Plain,
            reply: empty_reply("", ""),
        };
        match attachment {
            ReplyAttachment::Images(images, options) => {
                images_entry(spec, images, options.content_type)
            }
            ReplyAttachment::File(file) => {
                file.name.clone_into(&mut spec.reply.file_name);
                file.text.clone_into(&mut spec.reply.message);
                text_file_entry(spec)
            }
        }
    }
}

impl<W, L> ReplySink for NoticeReplyScope<'_, W, L>
where
    W: ReplyOutboxWriter,
    L: RoomChatLookup,
{
    fn format(&self) -> Format {
        Format::Plain
    }

    async fn send_message(&self, room: &str, message: &str) -> Result<(), SendError> {
        self.send_message_with_identity(room, message, None).await
    }

    async fn send_message_with_identity(
        &self,
        room: &str,
        message: &str,
        reply_identity: Option<&str>,
    ) -> Result<(), SendError> {
        let slot = self.require_identity(reply_identity)?;
        self.sink
            .transport
            .write(self.sink.message_entry(room, slot, message).await?)
            .await
    }

    async fn send_images(
        &self,
        room: &str,
        images: &[Bytes],
        options: ImageOptions<'_>,
    ) -> Result<(), SendError> {
        let slot = self.require_identity(options.reply_identity)?;
        let entry = self
            .sink
            .attachment_entry(room, slot, ReplyAttachment::Images(images, options))
            .await?;
        self.sink.transport.write(entry).await
    }

    async fn send_text_file(
        &self,
        room: &str,
        file_name: &str,
        text: &str,
    ) -> Result<(), SendError> {
        self.send_text_file_with_options(
            room,
            TextFile {
                name: file_name,
                text,
                reply_identity: None,
            },
        )
        .await
    }

    async fn send_text_file_with_options(
        &self,
        room: &str,
        file: TextFile<'_>,
    ) -> Result<(), SendError> {
        let slot = self.require_identity(file.reply_identity)?;
        let entry = self
            .sink
            .attachment_entry(room, slot, ReplyAttachment::File(file))
            .await?;
        self.sink.transport.write(entry).await
    }
}
