mod alarm;
mod broadcast_history;
mod broadcast_time;
mod calendar;
mod event_grade;
mod help;
mod live;
mod lookup;
mod member_info;
mod schedule;
mod schedule_poster;
mod upcoming;

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::{self, Future};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use hololive_dbtest::TestDatabase;
use hololive_store::template::Format;
use time::OffsetDateTime;
use time::macros::datetime;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

use super::{
    HandlerError, ImageOptions, ListReply, NoticeReply, NoticeStage, NoticeStageError,
    NoticeStager, ReplyAttachment, ReplySink, SendError, TextFile,
};
use crate::command;
use crate::formatter::{Formatter, REQUIRED_MESSAGE_STRINGS};
use crate::messaging::ErrorKey;

const ROLE: &str = "hololive_runtime";

pub fn test_now() -> OffsetDateTime {
    datetime!(2026 - 11 - 14 12:00:00 UTC)
}

pub fn cmd(room: &str) -> command::Context {
    command::Context {
        room: room.to_owned(),
        user_id: "user-1".to_owned(),
        user_name: "Tester".to_owned(),
        ..command::Context::default()
    }
}

pub async fn test_formatter() -> (TestDatabase, Formatter) {
    let db = TestDatabase::new().await;
    let pool = db.open_role_pool(ROLE).await;
    let templates = hololive_dbtest::messages::renderer(&pool).await;
    let strings = templates.strings().expect("message strings");
    strings
        .validate(&REQUIRED_MESSAGE_STRINGS)
        .expect("required message strings");
    let formatter = Formatter::new("!", templates, strings, true);
    (db, formatter)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ErrorEvent {
    pub message: String,
    pub error: String,
}

impl Visit for ErrorEvent {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        match field.name() {
            "message" => self.message = format!("{value:?}"),
            "error" => self.error = format!("{value:?}"),
            _ => {}
        }
    }
}

#[derive(Clone, Default)]
pub struct ErrorLog(Arc<Mutex<Vec<ErrorEvent>>>);

impl ErrorLog {
    pub fn events(&self) -> Vec<ErrorEvent> {
        self.0.lock().expect("error log").clone()
    }
}

impl Subscriber for ErrorLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() <= Level::WARN
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut entry = ErrorEvent::default();
        event.record(&mut entry);
        self.0.lock().expect("error log").push(entry);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

pub fn error_event(message: &str, error: &str) -> ErrorEvent {
    ErrorEvent {
        message: message.to_owned(),
        error: error.to_owned(),
    }
}

pub fn reported_key(outcome: Result<(), HandlerError>) -> ErrorKey {
    match outcome {
        Err(HandlerError::Reported(key)) => key,
        other => panic!("expected a reported failure, got {other:?}"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentImages {
    pub images: Vec<Bytes>,
    pub content_type: Option<String>,
    pub reply_identity: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentMessage {
    pub room: String,
    pub text: String,
    pub reply_identity: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentTextFile {
    pub room: String,
    pub name: String,
    pub text: String,
    pub reply_identity: Option<String>,
}

#[derive(Default)]
struct ReplyState {
    messages: Vec<SentMessage>,
    images: Vec<SentImages>,
    text_files: Vec<SentTextFile>,
    lists: Vec<ListReply>,
    next_image_err: VecDeque<SendError>,
    next_message_err: VecDeque<SendError>,
    next_text_file_err: VecDeque<SendError>,
    room_errors: HashMap<String, SendError>,
}

#[derive(Clone)]
pub struct FakeReply {
    format: Format,
    list_capacity: usize,
    state: Arc<Mutex<ReplyState>>,
}

impl FakeReply {
    pub fn plain() -> Self {
        Self {
            format: Format::Plain,
            list_capacity: 0,
            state: Arc::new(Mutex::new(ReplyState::default())),
        }
    }

    pub fn with_lists(list_capacity: usize) -> Self {
        Self {
            list_capacity,
            ..Self::plain()
        }
    }

    pub fn lists(&self) -> Vec<ListReply> {
        self.state.lock().expect("reply state").lists.clone()
    }

    pub fn fail_next_message(&self, error: SendError) {
        self.state
            .lock()
            .expect("reply state")
            .next_message_err
            .push_back(error);
    }

    pub fn fail_next_image(&self, error: SendError) {
        self.state
            .lock()
            .expect("reply state")
            .next_image_err
            .push_back(error);
    }

    pub fn fail_next_text_file(&self, error: SendError) {
        self.state
            .lock()
            .expect("reply state")
            .next_text_file_err
            .push_back(error);
    }

    pub fn fail_room(&self, room: &str, error: SendError) {
        self.state
            .lock()
            .expect("reply state")
            .room_errors
            .insert(room.to_owned(), error);
    }

    pub fn messages(&self) -> Vec<String> {
        self.state
            .lock()
            .expect("reply state")
            .messages
            .iter()
            .map(|msg| msg.text.clone())
            .collect()
    }

    pub fn sent_messages(&self) -> Vec<SentMessage> {
        self.state.lock().expect("reply state").messages.clone()
    }

    pub fn images(&self) -> Vec<SentImages> {
        self.state.lock().expect("reply state").images.clone()
    }

    pub fn text_files(&self) -> Vec<SentTextFile> {
        self.state.lock().expect("reply state").text_files.clone()
    }

    fn push_message(
        &self,
        room: &str,
        message: &str,
        reply_identity: Option<&str>,
    ) -> Result<(), SendError> {
        let mut guard = self.state.lock().expect("reply state");
        if let Some(err) = guard.room_errors.get(room).cloned() {
            return Err(err);
        }
        if let Some(err) = guard.next_message_err.pop_front() {
            return Err(err);
        }
        guard.messages.push(SentMessage {
            room: room.to_owned(),
            text: message.to_owned(),
            reply_identity: reply_identity.map(str::to_owned),
        });
        Ok(())
    }

    fn push_images(
        &self,
        room: &str,
        (images, options): (&[Bytes], ImageOptions<'_>),
        reply_identity: Option<&str>,
    ) -> Result<(), SendError> {
        let mut guard = self.state.lock().expect("reply state");
        if let Some(err) = guard.room_errors.get(room).cloned() {
            return Err(err);
        }
        if let Some(err) = guard.next_image_err.pop_front() {
            return Err(err);
        }
        guard.images.push(SentImages {
            images: images.to_vec(),
            content_type: options.content_type.map(str::to_owned),
            reply_identity: reply_identity.map(str::to_owned),
        });
        Ok(())
    }

    fn push_text_file(
        &self,
        room: &str,
        file: TextFile<'_>,
        reply_identity: Option<&str>,
    ) -> Result<(), SendError> {
        let mut guard = self.state.lock().expect("reply state");
        if let Some(err) = guard.room_errors.get(room).cloned() {
            return Err(err);
        }
        if let Some(err) = guard.next_text_file_err.pop_front() {
            return Err(err);
        }
        guard.text_files.push(SentTextFile {
            room: room.to_owned(),
            name: file.name.to_owned(),
            text: file.text.to_owned(),
            reply_identity: reply_identity.map(str::to_owned),
        });
        Ok(())
    }

    fn push_notice(
        &self,
        room: &str,
        reply: &NoticeReply<'_>,
    ) -> Result<NoticeStage, NoticeStageError> {
        let identity = Some(reply.identity);
        let stage = match self.push_message(room, reply.headline, identity) {
            Ok(()) => NoticeStage::Recorded,
            Err(SendError::Diverged(_)) => NoticeStage::EarlierPayload,
            Err(error) => return Err(error.into()),
        };
        let attached = match reply.attachment {
            ReplyAttachment::Images(images, options) => {
                self.push_images(room, (images, options), identity)
            }
            ReplyAttachment::File(file) => self.push_text_file(room, file, identity),
        };
        match attached {
            Ok(()) => Ok(stage),
            Err(SendError::Diverged(_)) => Ok(NoticeStage::EarlierPayload),
            Err(error) => Err(error.into()),
        }
    }
}

impl ReplySink for FakeReply {
    fn format(&self) -> Format {
        self.format
    }

    fn send_message(
        &self,
        room: &str,
        message: &str,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        future::ready(self.push_message(room, message, None))
    }

    fn send_images(
        &self,
        room: &str,
        images: &[Bytes],
        options: ImageOptions<'_>,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        future::ready(self.push_images(room, (images, options), None))
    }

    fn send_text_file(
        &self,
        room: &str,
        file: TextFile<'_>,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        future::ready(self.push_text_file(room, file, None))
    }

    fn list_capacity(&self) -> usize {
        self.list_capacity
    }

    fn send_list(
        &self,
        _room: &str,
        list: ListReply,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        self.state.lock().expect("reply state").lists.push(list);
        future::ready(Ok(()))
    }
}

impl NoticeStager for FakeReply {
    fn stage_notice(
        &self,
        room: &str,
        reply: NoticeReply<'_>,
    ) -> impl Future<Output = Result<NoticeStage, NoticeStageError>> + Send {
        future::ready(self.push_notice(room, &reply))
    }
}
