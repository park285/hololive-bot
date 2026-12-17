use std::cmp::Reverse;

use hololive_shared::member::{Member, Roster};
use icu_normalizer::ComposingNormalizerBorrowed;

const MAX_TITLE_CHARS: usize = 1000;
const MAX_AUTO_TAGS: usize = 3;

const SIGNATURE_MARKERS: &[&str] = &[
    "hololive",
    "ホロライブ",
    "홀로라이브",
    "holox",
    "dev_is",
    "re_gloss",
    "regloss",
    "flow glow",
    "flowglow",
    "アソビ★まわり隊",
];

const SIGNATURE_AFFIXES: &[&str] = &[
    "期生",
    "秘密結社",
    "所属",
    "公式",
    "official",
    "channel",
    "ch",
    "vtuber",
    "gamers",
    "ゲーマーズ",
    "english",
    "en",
    "indonesia",
    "id",
    "generation",
    "gen",
    "st",
    "nd",
    "rd",
    "th",
];

pub(super) fn normalize_spaces(text: &str) -> String {
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(text);
    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn clean_title(raw: &str, host: Option<&Member>, roster: &Roster) -> String {
    let base = normalize_spaces(raw);
    if base.is_empty() {
        return base;
    }
    let signature = Signature::new(host, roster);
    let mut current = base.as_str();
    loop {
        let next = strip_trailing_hashtags(current);
        let next = strip_trailing_signature(next, &signature);
        let next = next.trim();
        if next.len() == current.len() {
            break;
        }
        current = next;
    }
    let cleaned = if current.is_empty() {
        base.as_str()
    } else {
        current
    };
    truncate_chars(cleaned, MAX_TITLE_CHARS)
}

struct Signature<'a> {
    markers: Vec<String>,
    roster: &'a Roster,
}

impl<'a> Signature<'a> {
    fn new(host: Option<&Member>, roster: &'a Roster) -> Self {
        let mut markers: Vec<String> = SIGNATURE_MARKERS.iter().map(|s| (*s).to_owned()).collect();
        if let Some(member) = host {
            markers.extend(
                member
                    .identities()
                    .chain(member.units.iter().map(String::as_str))
                    .filter_map(name_marker),
            );
        }
        Self { markers, roster }
    }

    fn matches(&self, segment: &str) -> bool {
        let lower = segment.to_lowercase();
        if !self.markers.iter().any(|marker| lower.contains(marker)) {
            return false;
        }
        let mut names: Vec<String> = self
            .roster
            .members()
            .iter()
            .flat_map(Member::identities)
            .filter_map(name_marker)
            .chain(self.markers.iter().cloned())
            .collect();
        names.sort_by_key(|name| Reverse(name.len()));
        names
            .iter()
            .fold(lower, |rest, name| rest.replace(name.as_str(), " "))
            .split(|c: char| !c.is_alphanumeric())
            .map(|word| word.trim_matches(char::is_numeric))
            .all(|word| word.is_empty() || SIGNATURE_AFFIXES.contains(&word))
    }
}

fn name_marker(raw: &str) -> Option<String> {
    let name = normalize_spaces(raw).to_lowercase();
    (name.chars().count() >= 2).then_some(name)
}

fn is_hashtag_token(token: &str) -> bool {
    token
        .strip_prefix('#')
        .is_some_and(|body| !body.is_empty() && !body.chars().all(|c| c.is_ascii_digit()))
}

fn strip_trailing_hashtags(text: &str) -> &str {
    let mut current = text.trim_end();
    while let Some((head, tail)) = split_last_word(current) {
        if is_hashtag_token(tail) && !head.trim().is_empty() {
            current = head.trim_end();
        } else {
            break;
        }
    }
    current
}

fn split_last_word(text: &str) -> Option<(&str, &str)> {
    let pos = text.rfind(char::is_whitespace)?;
    Some((&text[..pos], text[pos..].trim_start()))
}

fn strip_trailing_signature<'a>(text: &'a str, signature: &Signature<'_>) -> &'a str {
    if let Some(stripped) = strip_trailing_bracket(text, ('【', '】'), signature) {
        return stripped;
    }
    if let Some(stripped) = strip_trailing_bracket(text, ('[', ']'), signature) {
        return stripped;
    }
    strip_trailing_delimiter(text, signature).unwrap_or(text)
}

fn strip_trailing_bracket<'a>(
    text: &'a str,
    (open, close): (char, char),
    signature: &Signature<'_>,
) -> Option<&'a str> {
    let without_close = text.strip_suffix(close)?;
    let start = without_close.rfind(open)?;
    let inner = &without_close[start + open.len_utf8()..];
    if !signature.matches(inner) {
        return None;
    }
    let head = trim_trailing_separators(&text[..start]);
    (!head.is_empty()).then_some(head)
}

fn strip_trailing_delimiter<'a>(text: &'a str, signature: &Signature<'_>) -> Option<&'a str> {
    [" / ", " | ", "|"]
        .into_iter()
        .filter_map(|sep| {
            let pos = text.rfind(sep)?;
            let tail = &text[pos + sep.len()..];
            if !signature.matches(tail) {
                return None;
            }
            let head = trim_trailing_separators(&text[..pos]);
            (!head.is_empty()).then_some((pos + sep.len(), sep.len(), head))
        })
        .max_by_key(|&(tail_start, sep_len, _)| (tail_start, sep_len))
        .map(|(_, _, head)| head)
}

fn trim_trailing_separators(text: &str) -> &str {
    text.trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, '/' | '|' | '｜' | '-' | '–' | '—')
    })
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => text[..idx].to_owned(),
        None => text.to_owned(),
    }
}

pub(super) fn auto_tags(availability: Option<&str>, broadcast_type: Option<&str>) -> Vec<String> {
    let mut tags = Vec::new();
    if availability == Some("MEMBERS_ONLY") || broadcast_type == Some("membership") {
        tags.push("멤버십".to_owned());
    }
    let genre = match broadcast_type {
        Some("watchalong") => Some("동시시청"),
        Some("singing") => Some("노래"),
        Some("asmr") => Some("ASMR"),
        Some("event") => Some("이벤트"),
        _ => None,
    };
    if let Some(label) = genre
        && !tags.iter().any(|existing| existing == label)
        && tags.len() < MAX_AUTO_TAGS
    {
        tags.push(label.to_owned());
    }
    tags
}
