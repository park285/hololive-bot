mod group;
mod history;
mod lists;
mod profile;
mod streams;
#[cfg(test)]
mod tests;
mod text;

use std::fmt;

use hololive_shared::contracts::alarm::AlarmKind;
use hololive_shared::messagestrings::{self, Key, MessageStrings, Requirements};
use hololive_shared::template::{self as view, Context, Format, Renderer, Request, TemplateKey};
use time::OffsetDateTime;

use crate::bot::messaging::ErrorKey;
use crate::templateview;

pub use group::{GroupSchedule, MemberStreams};
pub use history::{
    BroadcastHistoryEntry, BroadcastHistoryFilter, BroadcastTimeSummary, broadcast_history_empty,
};
pub use lists::{AlarmListEntry, CalendarEntry, DirectoryEntry, DirectoryGroup};
pub use streams::Stream;

const DEFAULT_PREFIX: &str = "!";

pub const RENDER_FAILURE: Key = Key {
    namespace: messagestrings::NAMESPACE_ERROR,
    name: "command_processing_failed",
    args: 0,
};

const fn alarm_type(kind: AlarmKind) -> Key {
    Key {
        namespace: messagestrings::NAMESPACE_ALARM_TYPE,
        name: kind.label(),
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

#[derive(Debug)]
pub enum HelpError {
    Render(view::Error),
    Empty,
}

impl fmt::Display for HelpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Render(_) => f.write_str("render"),
            Self::Empty => f.write_str("help template rendered empty"),
        }
    }
}

impl std::error::Error for HelpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Render(source) => Some(source),
            Self::Empty => None,
        }
    }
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
            format,
            now,
        }
    }

    pub fn resolve_error(&self, key: ErrorKey) -> &str {
        self.strings
            .lookup(messagestrings::NAMESPACE_ERROR, key.as_str())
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
    format: Format,
    now: OffsetDateTime,
}

impl Reply<'_> {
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
        let rendered = match Request::new(key, "", self.format, context) {
            Ok(request) => self.formatter.renderer.render(&request).await,
            Err(error) => Err(error),
        };
        match rendered {
            Ok(text) => Ok(text.trim_end_matches('\n').to_owned()),
            Err(error) => {
                tracing::error!(template_key = key.as_str(), error = %error, "template render failed");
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
