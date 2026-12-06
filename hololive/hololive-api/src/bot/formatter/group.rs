use std::fmt::Write as _;

use hololive_shared::kakaotext::{ZERO_WIDTH_SPACE, markdown_literal};
use hololive_shared::template as view;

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
    out.trim_end_matches('\n').to_owned()
}

impl Reply<'_> {
    fn group_message(self, parts: &[String], items: usize) -> String {
        self.fold(parts.join("\n\n"), templateview::should_fold_items(items))
    }

    fn split_group(self, heading: String, blocks: Vec<Block>, max_chars: usize) -> Vec<String> {
        let overflows = |parts: &[String], block: &Block, items: usize| {
            let mut candidate = parts.to_vec();
            candidate.push(block.text.clone());
            self.group_message(&candidate, items + block.items)
                .chars()
                .count()
                > max_chars
        };
        let mut messages = Vec::new();
        let mut parts = vec![heading];
        let mut items = 0;
        for (index, block) in blocks.into_iter().enumerate() {
            if index > 0 && overflows(&parts, &block, items) {
                messages.push(self.group_message(&parts, items));
                parts.clear();
                items = 0;
            }
            parts.push(block.text);
            items += block.items;
        }
        messages.push(self.group_message(&parts, items));
        messages
    }

    pub fn group_schedule(self, schedule: &GroupSchedule, max_chars: usize) -> Vec<String> {
        let rich = self.rich();
        let mut blocks = Vec::with_capacity(schedule.members.len() + 1);
        let mut total = 0;
        for member in &schedule.members {
            let entries = self.schedule_entries(&member.streams);
            total += member.streams.len();
            blocks.push(Block {
                text: member_block(rich, &member.name, member.streams.len(), &entries),
                items: entries.len(),
            });
        }
        if !schedule.idle.is_empty() {
            blocks.push(Block {
                text: format!("예정 없음: {}", display_line(&schedule.idle.join(", "))),
                items: 0,
            });
        }
        let heading = format!(
            "📅 {} 그룹 일정 · {total}개 · {}일 이내",
            emphasized(rich, &schedule.name),
            schedule.days
        );
        self.split_group(heading, blocks, max_chars)
    }
}
