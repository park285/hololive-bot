use std::fmt::Write as _;
use std::sync::LazyLock;

use hololive_store::messagestrings;
use regex::Regex;
use time::{Duration, OffsetDateTime};

use super::Reply;
use super::text::{self, display_line};
use crate::broadcasttype::Type;
use crate::templateview;

const TRUNCATED_NOTICE: &str = "조회 예산에 도달해 일부 결과만 표시했습니다.";
const PARTIAL_NOTICE: &str = "조회 한도에 도달해 최근 방송 일부만 합산했습니다.";
const SEPARATOR: &str = "──────────\n";
const TAG_OPEN: &str = "【";
const TAG_CLOSE: &str = "】";
const TAG_TRIM: &str = " \t\n\r　-_/|:：・,，、";

static MEMBERSHIP_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        "(?i)(メンバーシップ限定|メンバー限定配信|メンバー限定|メン限|members[\t\n\x0C\r _-]*only|member[\t\n\x0C\r _-]*only|membership)",
    )
    .expect("membership tag pattern compiles")
});

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BroadcastHistoryFilter {
    pub member_name: String,
    pub type_label: String,
    pub topic_id: String,
    pub days: i64,
    pub limit: i64,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BroadcastHistoryEntry {
    pub video_id: String,
    pub member_name: String,
    pub broadcast_type: Option<Type>,
    pub type_label: String,
    pub topic_id: String,
    pub title: String,
    pub started_at: Option<OffsetDateTime>,
    pub ended_at: Option<OffsetDateTime>,
    pub time: Option<OffsetDateTime>,
    pub time_label: String,
    pub url: String,
    pub has_thumbnail: bool,
    pub archive_unavailable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BroadcastTimeSummary {
    pub member_name: String,
    pub show_members: bool,
    pub days: i64,
    pub entries: Vec<BroadcastHistoryEntry>,
    pub partial: bool,
}

fn filter_line(filter: &BroadcastHistoryFilter) -> String {
    let mut parts = Vec::with_capacity(5);
    if !filter.member_name.is_empty() {
        parts.push(format!("멤버: {}", display_line(&filter.member_name)));
    }
    if !filter.type_label.is_empty() {
        parts.push(format!("타입: {}", display_line(&filter.type_label)));
    }
    if !filter.topic_id.is_empty() {
        parts.push(format!("topic: {}", display_line(&filter.topic_id)));
    }
    if filter.days > 0 {
        parts.push(format!("기간: 최근 {}일", filter.days));
    }
    if filter.limit > 0 {
        parts.push(format!("개수: 최대 {}건", filter.limit));
    }
    parts.join(" / ")
}

pub fn broadcast_history_empty(filter: &BroadcastHistoryFilter) -> String {
    let mut out = "조건에 맞는 종료된 방송 이력이 없습니다.".to_owned();
    let line = filter_line(filter);
    if !line.is_empty() {
        out.push('\n');
        out.push_str(&line);
    }
    if filter.truncated {
        out.push('\n');
        out.push_str(TRUNCATED_NOTICE);
    }
    out
}

fn display_history_title(broadcast_type: Option<Type>, title: &str) -> String {
    let title = title.trim();
    if broadcast_type != Some(Type::Membership) {
        return title.to_owned();
    }
    let Some((tag, rest)) = title
        .strip_prefix(TAG_OPEN)
        .and_then(|inner| inner.split_once(TAG_CLOSE))
    else {
        return title.to_owned();
    };
    let cleaned = MEMBERSHIP_TAG.replace_all(tag, "");
    let cleaned = cleaned.trim_matches(|ch| TAG_TRIM.contains(ch));
    let rest = rest.trim();
    if cleaned.is_empty() {
        rest.to_owned()
    } else {
        format!("{TAG_OPEN}{cleaned}{TAG_CLOSE}{rest}")
            .trim()
            .to_owned()
    }
}

fn end_time(started_at: OffsetDateTime, ended_at: OffsetDateTime) -> String {
    let (start_year, start_day) = text::kst_ordinal(started_at);
    let (end_year, end_day) = text::kst_ordinal(ended_at);
    if start_year == end_year && start_day == end_day {
        text::clock(ended_at)
    } else if start_year == end_year {
        text::month_day_time(ended_at)
    } else {
        text::full_time(ended_at)
    }
}

fn span(started_at: OffsetDateTime, entry: &BroadcastHistoryEntry, start: &str) -> String {
    match entry.ended_at {
        None => format!("{start} 시작"),
        Some(ended_at) => format!(
            "{start}~{} · {}",
            end_time(started_at, ended_at),
            text::duration((ended_at - started_at).max(Duration::ZERO))
        ),
    }
}

fn with_label(text: String, entry: &BroadcastHistoryEntry) -> String {
    if entry.time_label.is_empty() {
        text
    } else {
        format!("{text} {}", display_line(&entry.time_label))
    }
}

fn total_line(entries: &[BroadcastHistoryEntry]) -> String {
    let mut total = Duration::ZERO;
    let mut unknown = 0;
    for entry in entries {
        match (entry.started_at, entry.ended_at) {
            (Some(started_at), Some(ended_at)) => {
                total += (ended_at - started_at).max(Duration::ZERO);
            }
            _ => unknown += 1,
        }
    }
    let minutes = total.whole_minutes();
    let (hours, mins) = (minutes / 60, minutes % 60);
    let total = match (hours, mins) {
        (0, _) => format!("{mins}분"),
        (_, 0) => format!("{hours}시간"),
        _ => format!("{hours}시간 {mins}분"),
    };
    let mut line = format!("합계 {total} · {}회", entries.len());
    if unknown > 0 {
        let _ = write!(line, " (종료 미확인 {unknown}회 제외)");
    }
    line
}

impl Reply<'_> {
    fn unknown_time(self) -> String {
        self.formatter
            .strings
            .text(messagestrings::MISC_TIME_UNKNOWN)
            .to_owned()
    }

    fn history_span(self, entry: &BroadcastHistoryEntry) -> String {
        match (entry.started_at, entry.time) {
            (Some(started_at), _) => span(started_at, entry, &text::full_time(started_at)),
            (None, Some(time)) => with_label(text::full_time(time), entry),
            (None, None) => self.unknown_time(),
        }
    }

    fn time_span(self, entry: &BroadcastHistoryEntry) -> String {
        let date = |at: OffsetDateTime| {
            if text::kst_year(at) == text::kst_year(self.now) {
                text::month_day_time(at)
            } else {
                text::full_time(at)
            }
        };
        match (entry.started_at, entry.time) {
            (Some(started_at), _) => span(started_at, entry, &date(started_at)),
            (None, Some(time)) => with_label(date(time), entry),
            (None, None) => self.unknown_time(),
        }
    }

    fn write_history_entry(self, out: &mut String, index: usize, entry: &BroadcastHistoryEntry) {
        let (type_label, member_name) = (
            display_line(&entry.type_label),
            display_line(&entry.member_name),
        );
        let _ = if self.rich() {
            writeln!(out, "**[{type_label}] {member_name}**")
        } else {
            writeln!(out, "{index} · [{type_label}] {member_name}")
        };
        let title = text::display_title(&display_history_title(entry.broadcast_type, &entry.title));
        if !title.is_empty() {
            let _ = writeln!(out, "{title}");
        }
        let _ = write!(out, "⏰ {}", self.history_span(entry));
        if entry.archive_unavailable {
            out.push_str(" · 아카이브를 확인할 수 없어 종료 시각 미확인");
        }
        if !entry.topic_id.is_empty() {
            let _ = write!(out, " · topic: {}", display_line(&entry.topic_id));
        }
        out.push('\n');
        if !entry.url.is_empty() {
            let _ = writeln!(out, "{}", entry.url);
        }
        if entry.has_thumbnail && !entry.video_id.is_empty() {
            let command = format!("{}썸네일 {}", self.formatter.prefix(), entry.video_id);
            let _ = writeln!(out, "썸네일: {}", kakaoformat::escape_markdown(&command));
        }
    }

    pub fn broadcast_history(
        self,
        filter: &BroadcastHistoryFilter,
        entries: &[BroadcastHistoryEntry],
    ) -> String {
        if entries.is_empty() {
            return broadcast_history_empty(filter);
        }
        let mut out = if self.rich() {
            format!("**방송 이력 {}건**\n", entries.len())
        } else {
            format!("방송 이력 {}건\n", entries.len())
        };
        let line = filter_line(filter);
        if !line.is_empty() {
            let _ = writeln!(out, "{line}");
        }
        if filter.truncated {
            let _ = writeln!(out, "{TRUNCATED_NOTICE}");
        }
        out.push('\n');
        for (index, entry) in entries.iter().enumerate() {
            if index > 0 {
                out.push_str(SEPARATOR);
            }
            self.write_history_entry(&mut out, index + 1, entry);
        }
        let fold = templateview::should_fold_items(entries.len());
        self.fold(out.trim_end_matches('\n').to_owned(), fold)
    }

    fn time_entry(self, index: usize, show_members: bool, entry: &BroadcastHistoryEntry) -> String {
        let mut out = String::new();
        if !self.rich() {
            let _ = write!(out, "{index} · ");
        }
        if show_members {
            let _ = write!(out, "{} · ", display_line(&entry.member_name));
        }
        out.push_str(&self.time_span(entry));
        let label = display_line(&entry.type_label);
        if !label.is_empty() {
            let _ = write!(out, " · {label}");
        }
        out
    }

    pub fn broadcast_time(self, summary: &BroadcastTimeSummary) -> String {
        let name = display_line(&summary.member_name);
        if summary.entries.is_empty() {
            let message = format!(
                "📅 {name}: 최근 {}일 이내 종료된 방송이 없습니다.",
                summary.days
            );
            return if summary.partial {
                format!("{message}\n{PARTIAL_NOTICE}")
            } else {
                message
            };
        }
        let mut out = if self.rich() && !name.is_empty() {
            format!("📅 **{name}** 방송시간 · 최근 {}일\n", summary.days)
        } else {
            format!("📅 {name} 방송시간 · 최근 {}일\n", summary.days)
        };
        let _ = writeln!(out, "{}", total_line(&summary.entries));
        if summary.partial {
            let _ = writeln!(out, "{PARTIAL_NOTICE}");
        }
        out.push('\n');
        for (index, entry) in summary.entries.iter().enumerate() {
            let _ = writeln!(
                out,
                "{}",
                self.time_entry(index + 1, summary.show_members, entry)
            );
        }
        self.fold(out.trim_end_matches('\n').to_owned(), true)
    }
}
