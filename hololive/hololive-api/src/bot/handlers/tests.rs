mod alarm;
mod calendar;
mod event_grade;
mod help;
mod member_info;

use std::collections::VecDeque;
use std::future::{self, Future};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use hololive_dbtest::TestDatabase;
use hololive_shared::member::{self, Member, Roster};
use hololive_shared::messagestrings::MessageStrings;
use hololive_shared::template::{Format, Renderer};
use time::OffsetDateTime;
use time::macros::datetime;

use super::{ImageOptions, MemberLookup, ReplySink, SendError};
use crate::bot::command;
use crate::bot::formatter::{Formatter, REQUIRED_MESSAGE_STRINGS};
use crate::bot::matcher::Lookup;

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
    let db = TestDatabase::with_unlisted_migrations().await;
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
}

#[derive(Default)]
struct ReplyState {
    messages: Vec<String>,
    images: Vec<SentImages>,
    next_image_err: VecDeque<SendError>,
    next_message_err: VecDeque<SendError>,
}

pub struct FakeReply {
    format: Format,
    state: Mutex<ReplyState>,
}

impl FakeReply {
    pub fn plain() -> Self {
        Self {
            format: Format::Plain,
            state: Mutex::new(ReplyState::default()),
        }
    }

    pub fn fail_next_image(&self, error: SendError) {
        self.state
            .lock()
            .expect("reply state")
            .next_image_err
            .push_back(error);
    }

    pub fn messages(&self) -> Vec<String> {
        self.state.lock().expect("reply state").messages.clone()
    }

    pub fn images(&self) -> Vec<SentImages> {
        self.state.lock().expect("reply state").images.clone()
    }
}

impl ReplySink for FakeReply {
    fn format(&self) -> Format {
        self.format
    }

    fn send_message(
        &self,
        _room: &str,
        message: &str,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        let mut guard = self.state.lock().expect("reply state");
        if let Some(err) = guard.next_message_err.pop_front() {
            return future::ready(Err(err));
        }
        guard.messages.push(message.to_owned());
        future::ready(Ok(()))
    }

    fn send_images(
        &self,
        _room: &str,
        images: &[Bytes],
        options: ImageOptions<'_>,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        let mut guard = self.state.lock().expect("reply state");
        if let Some(err) = guard.next_image_err.pop_front() {
            return future::ready(Err(err));
        }
        guard.images.push(SentImages {
            images: images.to_vec(),
            content_type: options.content_type.map(str::to_owned),
        });
        future::ready(Ok(()))
    }

    fn send_text_file(
        &self,
        _room: &str,
        _file_name: &str,
        text: &str,
    ) -> impl Future<Output = Result<(), SendError>> + Send {
        self.state
            .lock()
            .expect("reply state")
            .messages
            .push(text.to_owned());
        future::ready(Ok(()))
    }
}

pub struct FakeLookup {
    roster: Arc<Roster>,
}

impl FakeLookup {
    pub fn new(members: Vec<Member>) -> Self {
        Self {
            roster: Arc::new(Roster::new(members)),
        }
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

    fn roster(&self) -> impl Future<Output = Result<Arc<Roster>, member::Error>> + Send {
        future::ready(Ok(Arc::clone(&self.roster)))
    }
}
