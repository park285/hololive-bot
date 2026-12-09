use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

use hololive_shared::member::Member;
use regex::Regex;

use super::config::glossary_text;
use super::extracted::ExtractedRow;
use super::text::lower;
use crate::scheduleposter::{RowStatus, Term, Week};

#[cfg(test)]
mod tests;

const EXTRACT_TEMPLATE: &str = include_str!("prompts/extract.txt");
const TRANSLATE_BASE: &str = include_str!("prompts/translate.txt");
const GLOSSARY_ORG: &str = "Hololive";
const EDITOR_NOTES_HEADING: &str = "Editor notes (guidance from the person who edits this schedule in Korean; apply each note to every row it fits, and follow a note wherever it differs from the rules above or from the other reference sections):";
const MARKER_HEADS: [&str; 4] = ["[update:", "[badges:", "[day off", "[cancelled"];

static CHANNEL_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)Ch\.|Ch。|ch\.|Channel|チャンネル|hololive|ReGLOSS|FLOW GLOW|holoX|所属")
        .expect("channel title compiles")
});

pub(super) fn short_ko(member: &Member) -> &str {
    if member.short_korean_name.is_empty() {
        &member.name_ko
    } else {
        &member.short_korean_name
    }
}

pub(super) fn name_table_members(members: &[Member]) -> Vec<&Member> {
    let mut named: Vec<&Member> = members
        .iter()
        .filter(|m| {
            !m.name_ja.is_empty()
                && !m.name_ko.is_empty()
                && !m.is_graduated
                && m.org() == GLOSSARY_ORG
        })
        .collect();
    named.sort_by(|a, b| a.name_ja.cmp(&b.name_ja));
    named
}

pub(super) fn poster_owner<'a>(channel_id: &str, members: &'a [Member]) -> Option<&'a Member> {
    members
        .iter()
        .find(|m| m.channel_id == channel_id && !m.name_ja.is_empty() && !m.name_ko.is_empty())
}

fn name_forms(member: &Member) -> String {
    let mut forms = vec![member.name_ja.as_str()];
    for alias in &member.aliases.ja {
        let alias = alias.trim();
        let nested = alias.contains(member.name_ja.as_str()) && alias != member.name_ja;
        if alias.is_empty() || forms.contains(&alias) || CHANNEL_TITLE.is_match(alias) || nested {
            continue;
        }
        forms.push(alias);
    }
    format!("{} ({})", forms.join(", "), member.name)
}

fn name_table_line(member: &Member) -> String {
    format!(
        "{} → {} / {}",
        name_forms(member),
        member.name_ko,
        short_ko(member)
    )
}

pub(super) fn build_extract_prompt(week: Week, named: &[&Member]) -> String {
    let mut prompt = EXTRACT_TEMPLATE
        .replace("{week_start}", &week.start().to_string())
        .replace("{week_end}", &week.end().to_string());
    prompt.push_str("\n\nKnown names (reading aid only):");
    for member in named {
        prompt.push('\n');
        prompt.push_str(&name_forms(member));
    }
    prompt
}

pub(super) fn poster_zone<'a>(zones: impl IntoIterator<Item = &'a str> + Clone) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for tz in zones.clone().into_iter().filter(|tz| !tz.is_empty()) {
        *counts.entry(tz).or_default() += 1;
    }
    let mut zone = "";
    for tz in zones {
        if counts.get(tz).copied().unwrap_or_default()
            > counts.get(zone).copied().unwrap_or_default()
        {
            zone = tz;
        }
    }
    zone.to_owned()
}

pub(super) fn earlier_renderings(terms: &[Term]) -> BTreeMap<String, String> {
    let mut renderings = BTreeMap::new();
    for term in terms
        .iter()
        .filter(|t| glossary_text(&t.source) && glossary_text(&t.ko))
    {
        renderings
            .entry(term.source.clone())
            .or_insert_with(|| term.ko.clone());
    }
    renderings
}

fn write_pairs(prompt: &mut String, pairs: &BTreeMap<String, String>) {
    if pairs.is_empty() {
        prompt.push_str("\n(none)");
        return;
    }
    for (key, value) in pairs {
        let _ = write!(prompt, "\n{key} → {value}");
    }
}

fn write_editor_notes(prompt: &mut String, memo: &str) {
    let notes: Vec<&str> = memo
        .split('\n')
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    if notes.is_empty() {
        return;
    }
    let _ = write!(prompt, "\n\n{EDITOR_NOTES_HEADING}\n{}", notes.join("\n"));
}

pub(super) struct TranslateInput<'a> {
    pub rows: &'a [ExtractedRow],
    pub zone: &'a str,
    pub owner: &'a Member,
    pub named: &'a [&'a Member],
    pub glossary: &'a BTreeMap<String, String>,
    pub renderings: &'a BTreeMap<String, String>,
    pub memo: &'a str,
}

pub(super) fn build_translate_prompt(input: &TranslateInput<'_>) -> String {
    let mut prompt = String::from(TRANSLATE_BASE);
    let zone = if input.zone.is_empty() {
        "(none)"
    } else {
        input.zone
    };
    let _ = write!(
        prompt,
        "\nPoster owner: {}\nPoster time zone: {zone}\n\nName table (names and nicknames (romaji) → Korean full name / short name):",
        name_table_line(input.owner)
    );
    for member in input.named {
        prompt.push('\n');
        prompt.push_str(&name_table_line(member));
    }
    prompt.push_str("\n\nGlossary (original → Korean):");
    write_pairs(&mut prompt, input.glossary);
    prompt.push_str("\n\nEarlier renderings (original → Korean):");
    write_pairs(&mut prompt, input.renderings);
    write_editor_notes(&mut prompt, input.memo);
    prompt.push_str("\n\nRows:");
    for (index, row) in input.rows.iter().enumerate() {
        prompt.push('\n');
        prompt.push_str(&row_line(index + 1, row));
    }
    prompt
}

fn row_line(index: usize, row: &ExtractedRow) -> String {
    let mut line = format!("{index}. {}", marker_safe(&row.text));
    if !row.badges.is_empty() {
        let badges: Vec<String> = row.badges.iter().map(|b| marker_safe(b)).collect();
        let _ = write!(line, " [badges: {}]", badges.join(", "));
    }
    match row.row_status() {
        Some(RowStatus::Off) => line.push_str(" [day off]"),
        Some(RowStatus::Cancelled) => line.push_str(" [cancelled]"),
        _ => {}
    }
    for update in &row.updates {
        let _ = write!(line, " [update: {}]", marker_safe(update));
    }
    line
}

pub(super) fn forges_marker(text: &str) -> bool {
    let lowered = lower(text);
    MARKER_HEADS.iter().any(|head| lowered.contains(head))
}

pub(super) fn marker_safe(text: &str) -> String {
    if !forges_marker(text) {
        return text.to_owned();
    }
    text.replace('[', "(").replace(']', ")")
}
