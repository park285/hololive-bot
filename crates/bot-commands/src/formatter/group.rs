use std::fmt::Write as _;

use hololive_shared::kakaotext::{ZERO_WIDTH_SPACE, markdown_literal};
use hololive_store::template as view;

use super::Reply;
use super::streams::Stream;
use super::text::{display_line, display_title};
use crate::templateview;

const SEPARATOR: &str = "──────────\n";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemberStreams {
    pub name: String,
    pub streams: Vec<Stream>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupSchedule {
    pub name: String,
    pub days: i64,
    pub members: Vec<MemberStreams>,
    pub idle: Vec<String>,
}

struct Block {
    text: String,
    items: usize,
}

fn emphasized(rich: bool, name: &str) -> String {
    let name = display_line(name);
    if rich { format!("**{name}**") } else { name }
}

fn write_entry(out: &mut String, rich: bool, index: usize, entry: &view::ScheduleEntry) {
    let _ = match (rich, entry.is_live) {
        (true, true) => writeln!(out, "🔴 **방송 중**"),
        (true, false) => writeln!(out, "**{}**", markdown_literal(&entry.time_info)),
        (false, true) => writeln!(out, "{index} · 🔴 방송 중"),
        (false, false) => writeln!(out, "{index} · {}", markdown_literal(&entry.time_info)),
    };
    let title = display_title(&entry.title);
    if !title.is_empty() {
        if !rich {
            out.push(ZERO_WIDTH_SPACE);
        }
        let _ = writeln!(out, "{title}");
    }
    if !entry.collab_members.is_empty() {
        let _ = writeln!(out, "콜라보: {}", display_line(&entry.collab_members));
    }
    if !entry.url.is_empty() {
        let _ = writeln!(out, "{}", entry.url);
    }
}

fn member_block(rich: bool, name: &str, total: usize, entries: &[view::ScheduleEntry]) -> String {
    let mut out = format!("{} · {total}개\n", emphasized(rich, name));
    if total > entries.len() {
        let _ = writeln!(out, "전체 {total}개 중 {}개 표시", entries.len());
    }
    for (index, entry) in entries.iter().enumerate() {
        if index > 0 {
            out.push_str(SEPARATOR);
        }
        write_entry(&mut out, rich, index + 1, entry);
    }
    out.truncate(out.trim_end_matches('\n').len());
    out
}

impl Reply<'_> {
    fn split_group(
        self,
        mut message: String,
        blocks: impl Iterator<Item = Block>,
        max_chars: usize,
    ) -> Vec<String> {
        let mut messages = Vec::new();
        let mut chars = message.chars().count();
        let mut items = 0;
        for (index, block) in blocks.enumerate() {
            let previous = message.len();
            let block_chars = block.text.chars().count();
            message.push_str("\n\n");
            message.push_str(&block.text);
            chars += 2 + block_chars;
            let exceeds = chars > max_chars
                || (chars + templateview::KAKAO_SEE_MORE_PADDING > max_chars
                    && self.formatter.see_more_fold
                    && templateview::should_fold_items(items + block.items)
                    && templateview::fold_parts(&message).is_some());
            if index > 0 && exceeds {
                message.truncate(previous);
                messages.push(self.fold(message, templateview::should_fold_items(items)));
                message = block.text;
                chars = block_chars;
                items = 0;
            }
            items += block.items;
        }
        messages.push(self.fold(message, templateview::should_fold_items(items)));
        messages
    }

    pub fn group_schedule(self, schedule: &GroupSchedule, max_chars: usize) -> Vec<String> {
        let rich = self.rich();
        let total: usize = schedule
            .members
            .iter()
            .map(|member| member.streams.len())
            .sum();
        let heading = format!(
            "📅 {} 그룹 일정 · {total}개 · {}일 이내",
            emphasized(rich, &schedule.name),
            schedule.days
        );
        let members = schedule.members.iter().map(|member| {
            let entries = self.schedule_entries(&member.streams);
            Block {
                text: member_block(rich, &member.name, member.streams.len(), &entries),
                items: entries.len(),
            }
        });
        let idle = (!schedule.idle.is_empty()).then(|| Block {
            text: format!("예정 없음: {}", display_line(&schedule.idle.join(", "))),
            items: 0,
        });
        self.split_group(heading, members.chain(idle), max_chars)
    }
}
