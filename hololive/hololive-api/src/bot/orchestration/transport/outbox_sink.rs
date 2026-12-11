use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use hololive_shared::kakaoroom::{Catalog, RoomLister};
use hololive_shared::template::Format;

use super::reply_request_id::{REPLY_PHASE, reply_client_request_id};
use super::stored_reply::{StoredReply, StoredReplyKind};
use crate::bot::durability::{
    Error as DurabilityError, ReplyInsertOutcome, ReplyOutboxEntry, ReplyOutboxRepository,
};
use crate::bot::handlers::{ImageOptions, ReplySink, ScopedReplySink, SendError, TextFile};
use crate::bot::official::{self, CallbackReply, ImageHost, PushReply, ReplyBuffer};

pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_TEXT_FILE_BYTES: usize = 30 << 20;

pub trait ReplyOutboxWriter: Send + Sync {
    fn record_reply(
        &self,
        entry: &ReplyOutboxEntry,
    ) -> impl Future<Output = Result<ReplyInsertOutcome, DurabilityError>> + Send;
}

impl ReplyOutboxWriter for ReplyOutboxRepository {
    fn record_reply(
        &self,
        entry: &ReplyOutboxEntry,
    ) -> impl Future<Output = Result<ReplyInsertOutcome, DurabilityError>> + Send {
        self.insert(entry)
    }
}

pub type OutboxWriteObserver =
    Arc<dyn Fn(Result<ReplyInsertOutcome, &DurabilityError>) + Send + Sync>;

#[derive(Clone)]
pub struct ObservedReplyOutbox {
    inner: ReplyOutboxRepository,
    on_write: Option<OutboxWriteObserver>,
}

impl ObservedReplyOutbox {
    pub const fn new(inner: ReplyOutboxRepository) -> Self {
        Self {
            inner,
            on_write: None,
        }
    }

    #[must_use]
    pub fn with_observer(inner: ReplyOutboxRepository, observer: OutboxWriteObserver) -> Self {
        Self {
            inner,
            on_write: Some(observer),
        }
    }
}

impl From<ReplyOutboxRepository> for ObservedReplyOutbox {
    fn from(inner: ReplyOutboxRepository) -> Self {
        Self::new(inner)
    }
}

impl ReplyOutboxWriter for ObservedReplyOutbox {
    async fn record_reply(
        &self,
        entry: &ReplyOutboxEntry,
    ) -> Result<ReplyInsertOutcome, DurabilityError> {
        let outcome = self.inner.insert(entry).await;
        if let Some(observer) = &self.on_write {
            match &outcome {
                Ok(inserted) => observer(Ok(*inserted)),
                Err(error) => observer(Err(error)),
            }
        }
        outcome
    }
}

pub trait RoomChatLookup: Send + Sync {
    fn open_chat(&self, room_id: &str) -> impl Future<Output = bool> + Send;
}

impl<L: RoomLister> RoomChatLookup for Catalog<L> {
    fn open_chat(&self, room_id: &str) -> impl Future<Output = bool> + Send {
        Self::open_chat(self, room_id)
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

impl<W, L> OutboxTransport<W, L>
where
    W: ReplyOutboxWriter,
    L: RoomChatLookup,
{
    pub const fn new(writer: W, rooms: Option<L>, markdown_replies: bool) -> Self {
        Self {
            writer,
            rooms,
            markdown_replies,
        }
    }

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

    pub async fn stage_text(&self, mut spec: EmissionSpec<'_>) -> Result<(), SendError> {
        let rich_text = matches!(spec.format, Format::RichText);
        spec.reply.kind = if rich_text {
            StoredReplyKind::RichText
        } else {
            StoredReplyKind::Text
        };
        if !rich_text {
            spec.reply.message = kakaoformat::render(&spec.reply.message);
        }
        self.record(spec).await
    }

    pub async fn stage_images(
        &self,
        mut spec: EmissionSpec<'_>,
        images: &[Bytes],
        content_type: Option<&str>,
    ) -> Result<(), SendError> {
        if images.is_empty() {
            return Err(SendError::Failed("send images: slice is empty".to_owned()));
        }
        if let [single] = images {
            spec.reply.kind = StoredReplyKind::Image;
            spec.reply.image = single.to_vec();
            if let Some(mime) = content_type {
                spec.reply.image_content_type = mime.trim().to_owned();
            }
        } else {
            spec.reply.kind = StoredReplyKind::Images;
            spec.reply.images = images.iter().map(|item| item.to_vec()).collect();
        }
        self.record(spec).await
    }

    pub async fn stage_text_file(&self, mut spec: EmissionSpec<'_>) -> Result<(), SendError> {
        if spec.reply.message.is_empty() || spec.reply.message.len() > MAX_TEXT_FILE_BYTES {
            return Err(SendError::Failed(
                "send text file: invalid payload size".to_owned(),
            ));
        }
        spec.reply.kind = StoredReplyKind::TextFile;
        self.record(spec).await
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

    pub async fn stage_kakao_push(
        &self,
        room: &str,
        slot: (&str, u64),
        reply: &PushReply,
    ) -> Result<(), SendError> {
        let payload = serde_json::to_string(reply)
            .map_err(|error| SendError::Failed(format!("encode kakao push reply: {error}")))?;
        self.write(outbox_entry(room, slot.0, slot.1, payload)?)
            .await
    }

    async fn record(&self, spec: EmissionSpec<'_>) -> Result<(), SendError> {
        let payload = serde_json::to_string(&spec.reply)
            .map_err(|error| SendError::Failed(format!("encode stored reply: {error}")))?;
        self.write(outbox_entry(
            spec.room,
            spec.identity,
            spec.ordinal,
            payload,
        )?)
        .await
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

fn outbox_entry(
    room: &str,
    identity: &str,
    ordinal: u64,
    payload: String,
) -> Result<ReplyOutboxEntry, SendError> {
    let identity = identity.trim();
    if identity.is_empty() {
        return Err(SendError::Failed(
            "reply identity is not configured".to_owned(),
        ));
    }
    let client_request_id = reply_client_request_id(identity, ordinal);
    if client_request_id.is_empty() {
        return Err(SendError::Failed(
            "reply client request id could not be derived".to_owned(),
        ));
    }
    Ok(ReplyOutboxEntry {
        message_id: identity.to_owned(),
        phase: REPLY_PHASE.to_owned(),
        ordinal,
        room_id: room.to_owned(),
        payload,
        client_request_id,
    })
}

#[derive(Default)]
struct OrdinalTracker {
    per_identity: Mutex<HashMap<String, u64>>,
}

impl OrdinalTracker {
    fn next(&self, identity: &str) -> u64 {
        let mut map = self
            .per_identity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = map.entry(identity.to_owned()).or_insert(0);
        let ordinal = *entry;
        *entry += 1;
        ordinal
    }
}

pub struct RequestReplySink<'a, W, L> {
    transport: &'a OutboxTransport<W, L>,
    identity: &'a str,
    thread_id: &'a str,
    format: Format,
    ordinals: OrdinalTracker,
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
            ordinals: OrdinalTracker::default(),
        }
    }

    fn spec<'b>(
        &'b self,
        room: &'b str,
        override_identity: Option<&'b str>,
        reply: StoredReply,
    ) -> EmissionSpec<'b> {
        let identity = override_identity
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(self.identity);
        let ordinal = self.ordinals.next(identity);
        EmissionSpec {
            room,
            identity,
            ordinal,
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
        self.send_message_with_identity(room, message, None).await
    }

    async fn send_message_with_identity(
        &self,
        room: &str,
        message: &str,
        reply_identity: Option<&str>,
    ) -> Result<(), SendError> {
        let reply = empty_reply(self.thread_id, message);
        self.transport
            .stage_text(self.spec(room, reply_identity, reply))
            .await
    }

    async fn send_images(
        &self,
        room: &str,
        images: &[Bytes],
        options: ImageOptions<'_>,
    ) -> Result<(), SendError> {
        let reply = empty_reply(self.thread_id, "");
        self.transport
            .stage_images(
                self.spec(room, options.reply_identity, reply),
                images,
                options.content_type,
            )
            .await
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
        let mut reply = empty_reply(self.thread_id, file.text);
        reply.file_name = file.name.to_owned();
        self.transport
            .stage_text_file(self.spec(room, file.reply_identity, reply))
            .await
    }
}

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
            transport: &self.transport,
            official_images: self.official_images.as_ref(),
            ordinals: OrdinalTracker::default(),
        }
    }
}

pub struct NoticeReplyScope<'a, W, L> {
    transport: &'a OutboxTransport<W, L>,
    official_images: Option<&'a Arc<ImageHost>>,
    ordinals: OrdinalTracker,
}

impl<W: ReplyOutboxWriter, L: RoomChatLookup> NoticeReplyScope<'_, W, L> {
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

    fn official_buffer(&self, room: &str) -> ReplyBuffer {
        ReplyBuffer::new(room, self.official_images.cloned())
    }

    async fn stage_official(
        &self,
        room: &str,
        slot: (&str, u64),
        buffer: ReplyBuffer,
    ) -> Result<(), SendError> {
        let reply = PushReply::build(buffer.into_components(false))
            .map_err(|error| SendError::Failed(format!("build kakao push reply: {error}")))?;
        self.transport.stage_kakao_push(room, slot, &reply).await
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
        let (identity, ordinal) = self.require_identity(reply_identity)?;
        if official::is_room(room) {
            let buffer = self.official_buffer(room);
            buffer.send_message(room, message).await?;
            return self.stage_official(room, (identity, ordinal), buffer).await;
        }
        let format = self.transport.reply_format(room, None).await;
        self.transport
            .stage_text(EmissionSpec {
                room,
                identity,
                ordinal,
                format,
                reply: empty_reply("", message),
            })
            .await
    }

    async fn send_images(
        &self,
        room: &str,
        images: &[Bytes],
        options: ImageOptions<'_>,
    ) -> Result<(), SendError> {
        let (identity, ordinal) = self.require_identity(options.reply_identity)?;
        if official::is_room(room) {
            let buffer = self.official_buffer(room);
            buffer.send_images(room, images, options).await?;
            return self.stage_official(room, (identity, ordinal), buffer).await;
        }
        let format = self.transport.reply_format(room, None).await;
        self.transport
            .stage_images(
                EmissionSpec {
                    room,
                    identity,
                    ordinal,
                    format,
                    reply: empty_reply("", ""),
                },
                images,
                options.content_type,
            )
            .await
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
        let (identity, ordinal) = self.require_identity(file.reply_identity)?;
        if official::is_room(room) {
            let buffer = self.official_buffer(room);
            buffer.send_text_file(room, file.name, file.text).await?;
            return self.stage_official(room, (identity, ordinal), buffer).await;
        }
        let format = self.transport.reply_format(room, None).await;
        let mut reply = empty_reply("", file.text);
        reply.file_name = file.name.to_owned();
        self.transport
            .stage_text_file(EmissionSpec {
                room,
                identity,
                ordinal,
                format,
                reply,
            })
            .await
    }
}

fn empty_reply(thread_id: &str, message: &str) -> StoredReply {
    StoredReply {
        file_name: String::new(),
        kind: StoredReplyKind::Text,
        message: message.to_owned(),
        image: Vec::new(),
        images: Vec::new(),
        thread_id: thread_id.to_owned(),
        image_content_type: String::new(),
    }
}
