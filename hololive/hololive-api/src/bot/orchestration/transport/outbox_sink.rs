use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use hololive_bot_commands::handlers::{ImageOptions, ReplySink, SendError, TextFile};
use hololive_bot_durability::durability::{
    Error as DurabilityError, ReplyInsertOutcome, ReplyOutboxEntry, ReplyOutboxRepository,
};
use hololive_store::kakaoroom::{Catalog, RoomLister};
use hololive_store::template::Format;

use self::entries::{empty_reply, images_entry, outbox_entry, text_entry, text_file_entry};
use super::stored_reply::StoredReply;
use crate::bot::official::CallbackReply;

mod entries;
mod notice;

pub use notice::NoticeReplySink;

pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_TEXT_FILE_BYTES: usize = 30 << 20;

pub trait ReplyOutboxWriter: Send + Sync {
    fn record_reply(
        &self,
        entry: &ReplyOutboxEntry,
    ) -> impl Future<Output = Result<ReplyInsertOutcome, DurabilityError>> + Send;
}

pub trait NoticeOutboxWriter: Send + Sync {
    fn record_pair(
        &self,
        entries: &[ReplyOutboxEntry; 2],
    ) -> impl Future<Output = Result<[ReplyInsertOutcome; 2], DurabilityError>> + Send;
}

pub type OutboxWriteObserver =
    Arc<dyn Fn(Result<ReplyInsertOutcome, &DurabilityError>) + Send + Sync>;

#[derive(Clone)]
pub struct ObservedReplyOutbox {
    inner: ReplyOutboxRepository,
    on_write: OutboxWriteObserver,
}

impl ObservedReplyOutbox {
    pub const fn new(inner: ReplyOutboxRepository, on_write: OutboxWriteObserver) -> Self {
        Self { inner, on_write }
    }
}

impl ReplyOutboxWriter for ObservedReplyOutbox {
    async fn record_reply(
        &self,
        entry: &ReplyOutboxEntry,
    ) -> Result<ReplyInsertOutcome, DurabilityError> {
        let outcome = self.inner.insert(entry).await;
        match &outcome {
            Ok(inserted) => (self.on_write)(Ok(*inserted)),
            Err(error) => (self.on_write)(Err(error)),
        }
        outcome
    }
}

impl NoticeOutboxWriter for ObservedReplyOutbox {
    async fn record_pair(
        &self,
        entries: &[ReplyOutboxEntry; 2],
    ) -> Result<[ReplyInsertOutcome; 2], DurabilityError> {
        let outcome = self.inner.insert_pair(entries).await;
        match &outcome {
            Ok(results) => results
                .iter()
                .for_each(|result| (self.on_write)(Ok(*result))),
            Err(error) => (self.on_write)(Err(error)),
        }
        outcome
    }
}

pub trait RoomChatLookup: Send + Sync {
    fn open_chat(&self, room_id: &str) -> impl Future<Output = bool> + Send;
}

impl<L: RoomLister> RoomChatLookup for Arc<Catalog<L>> {
    fn open_chat(&self, room_id: &str) -> impl Future<Output = bool> + Send {
        Catalog::open_chat(self, room_id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoomChatHint<'a> {
    pub room_type: &'a str,
    pub room_link_id: &'a str,
}

impl RoomChatHint<'_> {
    fn resolve_open_chat(self) -> Option<bool> {
        let room_type = self.room_type.trim();
        let room_link_id = self.room_link_id.trim();
        if room_type.is_empty() && room_link_id.is_empty() {
            return None;
        }
        Some(iris_client::webhook::is_open_chat(room_type, room_link_id))
    }
}

const fn format_for_open_chat(is_open: bool) -> Format {
    if is_open {
        Format::RichText
    } else {
        Format::Plain
    }
}

pub struct EmissionSpec<'a> {
    pub room: &'a str,
    pub identity: &'a str,
    pub ordinal: u64,
    pub format: Format,
    pub reply: StoredReply,
}

pub struct OutboxTransport<W, L> {
    writer: W,
    rooms: Option<L>,
    markdown_replies: bool,
}

impl<W, L> OutboxTransport<W, L> {
    pub const fn new(writer: W, rooms: Option<L>, markdown_replies: bool) -> Self {
        Self {
            writer,
            rooms,
            markdown_replies,
        }
    }
}

impl<W: Sync, L: RoomChatLookup> OutboxTransport<W, L> {
    pub async fn reply_format(&self, room_id: &str, hint: Option<RoomChatHint<'_>>) -> Format {
        if !self.markdown_replies {
            return Format::Plain;
        }
        if let Some(is_open) = hint.and_then(RoomChatHint::resolve_open_chat) {
            return format_for_open_chat(is_open);
        }
        if let Some(rooms) = &self.rooms {
            return format_for_open_chat(rooms.open_chat(room_id).await);
        }
        Format::Plain
    }
}

impl<W: ReplyOutboxWriter, L: Sync> OutboxTransport<W, L> {
    pub async fn stage_text(&self, spec: EmissionSpec<'_>) -> Result<(), SendError> {
        self.write(text_entry(spec)?).await
    }

    pub async fn stage_images(
        &self,
        spec: EmissionSpec<'_>,
        images: &[Bytes],
        content_type: Option<&str>,
    ) -> Result<(), SendError> {
        self.write(images_entry(spec, images, content_type)?).await
    }

    pub async fn stage_text_file(&self, spec: EmissionSpec<'_>) -> Result<(), SendError> {
        self.write(text_file_entry(spec)?).await
    }

    pub async fn stage_kakao_callback(
        &self,
        room: &str,
        identity: &str,
        reply: &CallbackReply,
    ) -> Result<(), SendError> {
        let payload = serde_json::to_string(reply)
            .map_err(|error| SendError::Failed(format!("encode kakao callback reply: {error}")))?;
        self.write(outbox_entry(room, identity, 0, payload)?).await
    }

    async fn write(&self, entry: ReplyOutboxEntry) -> Result<(), SendError> {
        let write = tokio::time::timeout(COMMAND_TIMEOUT, self.writer.record_reply(&entry)).await;
        match write {
            Ok(Ok(ReplyInsertOutcome::Inserted | ReplyInsertOutcome::AlreadyRecorded)) => Ok(()),
            Ok(Ok(ReplyInsertOutcome::PayloadDiverged)) => Err(SendError::Diverged(
                "reply staging failed: payload diverged".to_owned(),
            )),
            Ok(Err(error)) => Err(SendError::OutcomeUnknown(format!(
                "reply staging failed: {error}"
            ))),
            Err(_) => Err(SendError::OutcomeUnknown(
                "reply staging failed: timed out".to_owned(),
            )),
        }
    }
}

pub struct RequestReplySink<'a, W, L> {
    transport: &'a OutboxTransport<W, L>,
    identity: &'a str,
    thread_id: &'a str,
    format: Format,
    ordinal: AtomicU64,
}

impl<'a, W, L> RequestReplySink<'a, W, L> {
    pub fn new(
        transport: &'a OutboxTransport<W, L>,
        identity: &'a str,
        thread_id: Option<&'a str>,
        format: Format,
    ) -> Self {
        Self {
            transport,
            identity: identity.trim(),
            thread_id: thread_id.map_or_default(str::trim),
            format,
            ordinal: AtomicU64::new(0),
        }
    }

    fn spec<'b>(&'b self, room: &'b str, reply: StoredReply) -> EmissionSpec<'b> {
        EmissionSpec {
            room,
            identity: self.identity,
            ordinal: self.ordinal.fetch_add(1, Ordering::Relaxed),
            format: self.format,
            reply,
        }
    }
}

impl<W, L> ReplySink for RequestReplySink<'_, W, L>
where
    W: ReplyOutboxWriter,
    L: RoomChatLookup,
{
    fn format(&self) -> Format {
        self.format
    }

    async fn send_message(&self, room: &str, message: &str) -> Result<(), SendError> {
        let reply = empty_reply(self.thread_id, message);
        self.transport.stage_text(self.spec(room, reply)).await
    }

    async fn send_images(
        &self,
        room: &str,
        images: &[Bytes],
        options: ImageOptions<'_>,
    ) -> Result<(), SendError> {
        let reply = empty_reply(self.thread_id, "");
        self.transport
            .stage_images(self.spec(room, reply), images, options.content_type)
            .await
    }

    async fn send_text_file(&self, room: &str, file: TextFile<'_>) -> Result<(), SendError> {
        let mut reply = empty_reply(self.thread_id, file.text);
        reply.file_name = file.name.to_owned();
        self.transport.stage_text_file(self.spec(room, reply)).await
    }
}
