use std::fmt::Write as _;

use hololive_api_shared::scheduleposter::{
    ChangeKind, Post, RowStatus, Slot, Step, Week, normalize_day_time,
};
use time::Date;

use super::super::dates::{jst_clock, parse_date};
use super::super::extracted::ExtractedRow;
use super::super::prompt::marker_safe;
use super::items::clock_stamp;
use super::own_words;

const MATCH_PROMPT: &str = include_str!("../prompts/match.txt");
const POSTER_MATCH_PROMPT: &str = include_str!("../prompts/poster_match.txt");

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MatchRow {
    number: i32,
    day: Date,
    start: String,
    tz: String,
    status: RowStatus,
    text: String,
    updates: Vec<String>,
}

pub(super) fn match_rows(slots: &[Slot]) -> Vec<MatchRow> {
    slots
        .iter()
        .map(|slot| MatchRow {
            number: slot.number,
            day: slot.row.day,
            start: slot.row.start.clone(),
            tz: slot.row.tz.clone(),
            status: slot.row.status,
            text: slot.row.source_text.clone(),
            updates: slot.steps.iter().filter_map(step_update).collect(),
        })
        .collect()
}

fn prefixed(prefix: &str, value: &str) -> String {
    if value.is_empty() {
        String::new()
    } else {
        format!("{prefix}{value}")
    }
}

fn day_text(day: Option<Date>) -> String {
    day.map_or_else(|| "unknown day".to_owned(), |day| day.to_string())
}

fn step_memo(step: &Step) -> Option<String> {
    let change = &step.change;
    let start = change.start.as_deref().unwrap_or_default();
    Some(match change.kind {
        ChangeKind::TimeChanged => {
            let previous = if step.prev_start.is_empty() {
                "none"
            } else {
                step.prev_start.as_str()
            };
            format!("start {previous} -> {start}")
        }
        ChangeKind::Confirmed => format!("confirmed{}", prefixed(" at ", start)),
        ChangeKind::Tentative if start.is_empty() => "time undecided".to_owned(),
        ChangeKind::Tentative => format!("time undecided (around {start})"),
        ChangeKind::Cancelled => ChangeKind::Cancelled.into_str().to_owned(),
        ChangeKind::Off => "day off".to_owned(),
        ChangeKind::Moved | ChangeKind::MovedOut => format!(
            "moved from {} to {}{}",
            day_text(step.prev_day),
            day_text(change.day),
            prefixed(" ", start)
        ),
        ChangeKind::Added => "stream announced on this day".to_owned(),
        ChangeKind::ContentChanged => String::new(),
        ChangeKind::Same | ChangeKind::Rejected => return None,
    })
}

fn step_update(step: &Step) -> Option<String> {
    let change = &step.change;
    if change.kind == ChangeKind::Added && change.slot == 0 && change.target_post_id == 0 {
        let posted = change.posted_at.map_or_else(String::new, jst_clock);
        return Some(format!("added by post {posted}"));
    }
    let mut memo = step_memo(step)?;
    if !change.text.is_empty() {
        if !memo.is_empty() {
            memo.push_str("; ");
        }
        memo.push('"');
        memo.push_str(&marker_safe(&change.text));
        memo.push('"');
    }
    Some(memo)
}

impl MatchRow {
    fn line(&self) -> String {
        let mut line = format!("{}. {}", self.number, self.day);
        if !self.start.is_empty() {
            line.push(' ');
            line.push_str(&self.start);
            line.push_str(&prefixed(" ", &self.tz));
        }
        let _ = write!(
            line,
            " [{}] {}",
            self.status.into_str(),
            marker_safe(&self.text)
        );
        for update in &self.updates {
            let _ = write!(line, " [update: {update}]");
        }
        line
    }
}

const XML_BOUNDARY_TAGS: [&str; 3] = ["current_schedule", "updated_schedule", "post"];

fn is_boundary_tag(bytes: &[u8], start: usize) -> bool {
    if bytes.get(start) != Some(&b'<') {
        return false;
    }
    let mut pos = start + 1;
    while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
        pos += 1;
    }
    if bytes.get(pos) == Some(&b'/') {
        pos += 1;
        while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
    }
    XML_BOUNDARY_TAGS.iter().any(|tag| {
        let end = pos + tag.len();
        end < bytes.len()
            && bytes[pos..end].eq_ignore_ascii_case(tag.as_bytes())
            && matches!(bytes[end], b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r')
    })
}

pub(super) fn escape_xml_boundaries(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut last = 0;
    for index in 0..bytes.len() {
        if is_boundary_tag(bytes, index) {
            out.push_str(&text[last..index]);
            out.push_str("&lt;");
            last = index + 1;
        }
    }
    if last == 0 {
        return text.to_owned();
    }
    out.push_str(&text[last..]);
    out
}

fn write_xml_section(prompt: &mut String, tag: &str, content: &str) {
    let escaped = escape_xml_boundaries(content);
    let _ = writeln!(prompt, "<{tag}>");
    if !escaped.is_empty() {
        prompt.push_str(&escaped);
        if !escaped.ends_with('\n') {
            prompt.push('\n');
        }
    }
    let _ = write!(prompt, "</{tag}>");
}

fn prompt_head(template: &str, post: &Post, week: Week, rows: &[MatchRow]) -> String {
    let mut prompt = String::from(template);
    let _ = writeln!(prompt, "Post timestamp: {} JST", jst_clock(post.posted_at));
    let _ = writeln!(prompt, "Current week: {} to {}", week.start(), week.end());
    let lines: Vec<String> = rows.iter().map(MatchRow::line).collect();
    write_xml_section(&mut prompt, "current_schedule", &lines.join("\n"));
    prompt
}

pub(super) fn build_match_prompt(post: &Post, week: Week, rows: &[MatchRow]) -> String {
    let mut prompt = prompt_head(MATCH_PROMPT, post, week, rows);
    prompt.push('\n');
    write_xml_section(&mut prompt, "post", &post.body);
    prompt
}

pub(super) struct PosterMatch<'a> {
    pub post: &'a Post,
    pub body: &'a str,
    pub poster_block: &'a str,
    pub week: Week,
    pub rows: &'a [MatchRow],
}

pub(super) fn build_poster_match_prompt(input: &PosterMatch<'_>) -> String {
    let mut prompt = prompt_head(POSTER_MATCH_PROMPT, input.post, input.week, input.rows);
    prompt.push('\n');
    write_xml_section(&mut prompt, "updated_schedule", input.poster_block);
    prompt.push('\n');
    write_xml_section(&mut prompt, "post", input.body);
    prompt
}

pub(super) struct PosterWindow<'a> {
    pub week: Week,
    pub lower: Date,
    pub posted: &'a str,
}

fn poster_line(row: &ExtractedRow, window: &PosterWindow<'_>) -> Option<String> {
    let day = parse_date(&row.date)
        .filter(|day| *day >= window.week.start() && *day <= window.week.end())?;
    let start = row.start.as_deref().unwrap_or_default();
    if normalize_day_time(day, start).0 < window.lower {
        return None;
    }
    if !start.is_empty() && clock_stamp(day, start).as_str() < window.posted {
        return None;
    }
    let mut line = format!("- {}", row.date);
    if !start.is_empty() {
        line.push(' ');
        line.push_str(start);
    }
    let _ = write!(line, " ({}) {}", row.status, marker_safe(&row.text));
    if !row.badges.is_empty() {
        let badges: Vec<String> = row.badges.iter().map(|badge| marker_safe(badge)).collect();
        let _ = write!(line, " (badges: {})", badges.join(", "));
    }
    Some(line)
}

pub(super) fn format_extracted_poster_rows(
    rows: &[ExtractedRow],
    window: &PosterWindow<'_>,
) -> String {
    rows.iter()
        .filter_map(|row| poster_line(row, window))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn poster_judge_body(body: &str, poster_block: &str) -> String {
    let own = own_words(body);
    let rest = &body[own.len()..];
    format!("{own}\n\n{poster_block}{rest}")
}
