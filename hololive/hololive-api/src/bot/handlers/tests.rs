mod alarm;
mod broadcast_history;
mod broadcast_time;
mod calendar;
mod event_grade;
mod help;
mod live;
mod member_info;
mod schedule;
mod schedule_poster;
mod upcoming;

use std::collections::{HashMap, VecDeque};
use std::future::{self, Future};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use hololive_dbtest::TestDatabase;
use hololive_shared::member::{self, Member, Roster};
use hololive_shared::messagestrings::MessageStrings;
use hololive_shared::postgres::Error as PgError;
use hololive_shared::template::{Format, Renderer};
use time::OffsetDateTime;
use time::macros::datetime;

use super::{ImageOptions, ListReply, MemberLookup, NoticeStager, ReplySink, SendError, TextFile};
use crate::bot::command;
use crate::bot::formatter::{Formatter, REQUIRED_MESSAGE_STRINGS};
use crate::bot::matcher::{self, Group, Lookup};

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
    let strings = MessageStrings::load(&pool).await.expect("message strings");
    strings
        .validate(&REQUIRED_MESSAGE_STRINGS)
        .expect("required message strings");
    let formatter = Formatter::new("!", Renderer::new(pool), strings, true);
    (db, formatter)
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

    fn push_text_file(&self, room: &str, file: TextFile<'_>) -> Result<(), SendError> {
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
            reply_identity: file.reply_identity.map(str::to_owned),
        });
        Ok(())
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

    fn send_message_with_identity(
        &self,
        room: &str,
        message: &str,
        reply_identity: Option<&str>,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        future::ready(self.push_message(room, message, reply_identity))
    }

    fn send_images(
        &self,
        room: &str,
        images: &[Bytes],
        options: ImageOptions<'_>,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        let mut guard = self.state.lock().expect("reply state");
        if let Some(err) = guard.room_errors.get(room).cloned() {
            return future::ready(Err(err));
        }
        if let Some(err) = guard.next_image_err.pop_front() {
            return future::ready(Err(err));
        }
        guard.images.push(SentImages {
            images: images.to_vec(),
            content_type: options.content_type.map(str::to_owned),
            reply_identity: options.reply_identity.map(str::to_owned),
        });
        future::ready(Ok(()))
    }

    fn send_text_file(
        &self,
        room: &str,
        file_name: &str,
        text: &str,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        future::ready(self.push_text_file(
            room,
            TextFile {
                name: file_name,
                text,
                reply_identity: None,
            },
        ))
    }

    fn send_text_file_with_options(
        &self,
        room: &str,
        file: TextFile<'_>,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        future::ready(self.push_text_file(room, file))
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
    async fn stage_notice(
        &self,
        room: &str,
        reply: super::NoticeReply<'_>,
    ) -> Result<super::NoticeStage, super::NoticeStageError> {
        let stage = match self
            .send_message_with_identity(room, reply.headline, Some(reply.identity))
            .await
        {
            Ok(()) => super::NoticeStage::Recorded,
            Err(SendError::Diverged(_)) => super::NoticeStage::EarlierPayload,
            Err(error) => return Err(error.into()),
        };
        match reply.attachment.send(self, room).await {
            Ok(()) => Ok(stage),
            Err(SendError::Diverged(_)) => Ok(super::NoticeStage::EarlierPayload),
            Err(error) => Err(error.into()),
        }
    }
}

pub struct FakeLookup {
    roster: Arc<Roster>,
    groups: HashMap<String, Group>,
    display_names_error: Option<member::Error>,
}

impl FakeLookup {
    pub fn new(members: Vec<Member>) -> Self {
        Self {
            roster: Arc::new(Roster::new(members)),
            groups: HashMap::new(),
            display_names_error: None,
        }
    }

    pub fn with_group(mut self, query: &str, group: Group) -> Self {
        self.groups.insert(query.trim().to_owned(), group);
        self
    }

    pub fn with_display_names_error(mut self) -> Self {
        self.display_names_error = Some(member::Error::Query(PgError::PoolClosed));
        self
    }
}

impl MemberLookup for FakeLookup {
    fn find_member_profile(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Lookup<Member>, member::Error>> + Send {
        let trimmed = query.trim();
        let matches: Vec<Member> = self
            .roster
            .members()
            .iter()
            .filter(|member| {
                [
                    member.name.as_str(),
                    member.name_ko.as_str(),
                    member.short_korean_name.as_str(),
                    member.name_ja.as_str(),
                ]
                .into_iter()
                .chain(member.aliases.iter())
                .any(|candidate| !candidate.is_empty() && candidate.contains(trimmed))
            })
            .cloned()
            .collect();
        let outcome = match matches.len() {
            0 => Lookup::NotFound,
            1 => Lookup::Found(matches.into_iter().next().expect("one member")),
            _ => Lookup::Ambiguous(matches),
        };
        future::ready(Ok(outcome))
    }

    fn member_by_channel_id(
        &self,
        channel_id: &str,
    ) -> impl Future<Output = Result<Option<Member>, member::Error>> + Send {
        future::ready(Ok(self.roster.find(channel_id).cloned()))
    }

    fn find_group(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Option<Group>, member::Error>> + Send {
        future::ready(Ok(self.groups.get(query.trim()).cloned()))
    }

    fn member_display_names(
        &self,
        channel_ids: &[String],
    ) -> impl Future<Output = Result<HashMap<String, String>, member::Error>> + Send {
        if self.display_names_error.is_some() {
            return future::ready(Err(member::Error::Query(PgError::PoolClosed)));
        }
        let mut names = HashMap::new();
        for channel_id in channel_ids {
            if let Some(member) = self.roster.find(channel_id) {
                names.insert(channel_id.clone(), matcher::display_name(member).to_owned());
            }
        }
        future::ready(Ok(names))
    }

    fn roster(&self) -> impl Future<Output = Result<Arc<Roster>, member::Error>> + Send {
        future::ready(Ok(Arc::clone(&self.roster)))
    }
}
