mod group;
mod history;
mod lists;
mod profile;
mod streams;
#[cfg(test)]
mod tests;
mod text;

use hololive_model::contracts::alarm::AlarmKind;
use hololive_store::messagestrings::{self, Key, MessageStrings, Requirements};
use hololive_store::template::{self as view, Context, Format, Renderer, Request, TemplateKey};
use time::OffsetDateTime;

use crate::messaging::ErrorKey;
use crate::templateview;

pub use group::{GroupSchedule, MemberStreams};
pub use history::{
    BroadcastHistoryEntry, BroadcastHistoryFilter, BroadcastTimeSummary, broadcast_history_empty,
};
pub use lists::{AlarmListEntry, DirectoryEntry, DirectoryGroup};
pub use streams::{
    LIVE_PAGE_PATH, ListEntry, ListReply, ListSpace, MAX_PAGE_CHANNELS, PAGE_CHANNEL_PARAM,
    PAGE_DAYS_PARAM, SCHEDULE_PAGE_PATH, Stream, StreamPageView, StreamRow, UPCOMING_PAGE_PATH,
    is_page_channel_id, live_list, live_page, live_streams, picked_page, schedule_page,
    schedule_page_path, upcoming_page, upcoming_page_path,
};

const DEFAULT_PREFIX: &str = "!";

pub const RENDER_FAILURE: Key = Key {
    namespace: messagestrings::NAMESPACE_ERROR,
    name: "command_processing_failed",
    args: 0,
};

const fn alarm_type(kind: AlarmKind) -> Key {
    Key {
        namespace: messagestrings::NAMESPACE_ALARM_TYPE,
        name: kind.into_str(),
        args: 0,
    }
}

const REQUIRED_KEYS: [Key; 11] = [
    RENDER_FAILURE,
    messagestrings::MISC_SCHEDULE_POSTER_NOT_FOUND,
    messagestrings::MISC_TIME_UNKNOWN,
    messagestrings::ALARM_TYPE_ALL,
    messagestrings::TIME_FMT_STREAM_TIME_DAYS,
    messagestrings::TIME_FMT_STREAM_TIME_HOURS_MINUTES,
    messagestrings::TIME_FMT_STREAM_TIME_MINUTES,
    messagestrings::NOTIFY_GRADUATED_MEMBER_WARNING,
    alarm_type(AlarmKind::Live),
    alarm_type(AlarmKind::Community),
    alarm_type(AlarmKind::Shorts),
];

pub const REQUIRED_MESSAGE_STRINGS: Requirements<'static> = Requirements {
    keys: &REQUIRED_KEYS,
    namespaces: &[
        messagestrings::NAMESPACE_ORG,
        messagestrings::NAMESPACE_ALARM_TYPE,
    ],
};

#[derive(Debug, thiserror::Error)]
pub enum HelpError {
    #[error("render")]
    Render(#[source] view::Error),
    #[error("help template rendered empty")]
    Empty,
}

#[derive(Debug)]
pub struct Formatter {
    prefix: String,
    renderer: Renderer,
    strings: MessageStrings,
    see_more_fold: bool,
}

impl Formatter {
    pub fn new(
        prefix: &str,
        renderer: Renderer,
        strings: MessageStrings,
        see_more_fold: bool,
    ) -> Self {
        let prefix = if prefix.trim().is_empty() {
            DEFAULT_PREFIX
        } else {
            prefix
        };
        Self {
            prefix: prefix.to_owned(),
            renderer,
            strings,
            see_more_fold,
        }
    }

    pub fn prefix(&self) -> &str {
        let trimmed = self.prefix.trim();
        if trimmed.is_empty() {
            DEFAULT_PREFIX
        } else {
            trimmed
        }
    }

    pub const fn reply(&self, format: Format, now: OffsetDateTime) -> Reply<'_> {
        Reply {
            formatter: self,
            channel: "",
            format,
            now,
        }
    }

    pub fn resolve_error(&self, key: ErrorKey) -> &str {
        self.strings
            .lookup(messagestrings::NAMESPACE_ERROR, key.into_str())
            .unwrap_or_default()
    }

    pub fn schedule_poster_not_found(&self) -> &str {
        self.strings
            .text(messagestrings::MISC_SCHEDULE_POSTER_NOT_FOUND)
    }

    pub fn broadcast_time_usage(&self) -> String {
        let example = format!("{}방송시간 페코라", self.prefix());
        format!(
            "❌ 멤버 이름을 입력해주세요.\n예) {}",
            kakaoformat::escape_markdown(&example)
        )
    }

    fn render_failure_text(&self) -> String {
        self.strings.text(RENDER_FAILURE).to_owned()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Reply<'a> {
    formatter: &'a Formatter,
    channel: &'a str,
    format: Format,
    now: OffsetDateTime,
}

impl<'a> Reply<'a> {
    pub(crate) const fn for_channel(self, channel: &'a str) -> Self {
        Self { channel, ..self }
    }

    pub(crate) fn for_channels(self, channels: &'a [String]) -> Self {
        match channels {
            [id] => self.for_channel(id),
            _ => self,
        }
    }

    const fn rich(self) -> bool {
        matches!(self.format, Format::RichText)
    }

    fn fold(self, text: String, eligible: bool) -> String {
        if self.formatter.see_more_fold && eligible {
            templateview::fold_for_see_more(&text)
        } else {
            text
        }
    }

    async fn render<C: Context + Sync>(
        self,
        key: TemplateKey,
        context: &C,
    ) -> Result<String, view::Error> {
        let rendered = match Request::new(key, self.channel, self.format, context) {
            Ok(request) => self.formatter.renderer.render(request).await,
            Err(error) => Err(error),
        };
        match rendered {
            Ok(mut text) => {
                text.truncate(text.trim_end_matches('\n').len());
                Ok(text)
            }
            Err(error) => {
                tracing::error!(template_key = key.into_str(), error = %error, "template render failed");
                Err(error)
            }
        }
    }

    async fn render_or_failure<C: Context + Sync>(self, key: TemplateKey, context: &C) -> String {
        self.render(key, context)
            .await
            .unwrap_or_else(|_| self.formatter.render_failure_text())
    }

    async fn render_response<C: Context + Sync>(
        self,
        key: TemplateKey,
        context: &C,
        fold: bool,
    ) -> String {
        match self.render(key, context).await {
            Ok(text) => self.fold(text, fold),
            Err(_) => self.formatter.render_failure_text(),
        }
    }

    pub fn graduated_member_warning(self) -> String {
        let text = self
            .formatter
            .strings
            .text(messagestrings::NOTIFY_GRADUATED_MEMBER_WARNING);
        let warning = text.trim_end_matches(['\r', '\n']);
        if warning.is_empty() {
            return text.to_owned();
        }
        let literal = kakaoformat::escape_markdown(warning);
        let literal = if self.rich() {
            format!("**{literal}**")
        } else {
            literal
        };
        literal + &text[warning.len()..]
    }

    pub async fn member_not_found(self, member_name: &str) -> String {
        let context = view::MemberLookup {
            member_name: member_name.to_owned(),
        };
        self.render_or_failure(TemplateKey::CmdMemberNotFound, &context)
            .await
    }

    pub async fn help_content(self) -> Result<String, HelpError> {
        let context = view::Help {
            prefix: self.formatter.prefix.clone(),
        };
        let rendered = self
            .render(TemplateKey::CmdHelp, &context)
            .await
            .map_err(HelpError::Render)?;
        if rendered.trim().is_empty() {
            return Err(HelpError::Empty);
        }
        Ok(self.fold(rendered, true))
    }

    pub async fn help(self) -> String {
        self.help_content()
            .await
            .unwrap_or_else(|_| self.formatter.render_failure_text())
    }
}

fn count(len: usize) -> i64 {
    i64::try_from(len).unwrap_or(i64::MAX)
}
