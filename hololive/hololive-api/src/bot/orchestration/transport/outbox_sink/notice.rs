use std::sync::Arc;

use hololive_bot_commands::handlers::{
    NoticeReply, NoticeStage, NoticeStageError, NoticeStager, ReplyAttachment, ReplySink, SendError,
};
use hololive_bot_durability::durability::{ReplyInsertOutcome, ReplyOutboxEntry};
use hololive_store::template::Format;

use super::entries::EmissionSpec;
use super::entries::{empty_reply, images_entry, push_entry, text_entry, text_file_entry};
use super::{COMMAND_TIMEOUT, NoticeOutboxWriter, OutboxTransport, RoomChatLookup};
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
