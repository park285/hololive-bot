use icu_normalizer::ComposingNormalizerBorrowed;

use super::Type;
use super::rules::{Rules, TitleRule, normalize_topic};

pub const MIN_DECISION_CONFIDENCE: f64 = 0.3;

const TITLE_TAG_DELIMS: [(&str, &str); 4] = [("【", "】"), ("〖", "〗"), ("≪", "≫"), ("◤", "◢")];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassificationSource {
    Title,
    Topic,
    Reviewed,
    Player,
    Gemini,
    Unknown,
}

impl ClassificationSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Topic => "topic",
            Self::Reviewed => "reviewed",
            Self::Player => "player",
            Self::Gemini => "gemini",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Classification {
    pub kind: Type,
    pub source: ClassificationSource,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decision {
    pub kind: Type,
    pub confidence: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Signals {
    pub player_members_only: bool,
    pub decision: Option<Decision>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoInput<'a> {
    pub video_id: &'a str,
    pub channel_id: &'a str,
    pub topic_id: &'a str,
    pub title: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Strength {
    Unknown,
    Generic,
    Lead,
    Strong,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TitleMatch {
    kind: Type,
    strength: Strength,
}

pub fn classify_with_source(topic_id: &str, title: &str) -> Classification {
    let rules = Rules::embedded();
    let topic_type = classify_topic(rules, topic_id);
    let title_match = classify_title(rules, title);
    if title_overrides_topic(title_match, topic_type) {
        return Classification {
            kind: title_match.kind,
            source: ClassificationSource::Title,
        };
    }
    if topic_type != Type::Unknown {
        return Classification {
            kind: topic_type,
            source: ClassificationSource::Topic,
        };
    }
    if title_match.kind != Type::Unknown {
        return Classification {
            kind: title_match.kind,
            source: ClassificationSource::Title,
        };
    }
    Classification {
        kind: Type::Unknown,
        source: ClassificationSource::Unknown,
    }
}

pub fn classify(topic_id: &str, title: &str) -> Type {
    classify_with_source(topic_id, title).kind
}

pub fn normalize_topic_id(value: &str) -> String {
    normalize_topic(value)
}

pub fn topic_matches(topic_id: &str, wanted: &str) -> bool {
    let wanted = normalize_topic(wanted);
    if wanted.is_empty() {
        return true;
    }
    topic_id
        .split(',')
        .map(normalize_topic)
        .any(|part| !part.is_empty() && part == wanted)
}

pub fn classify_video(video: VideoInput<'_>, signals: Signals) -> Classification {
    let rules = Rules::embedded();
    let classification = classify_with_source(video.topic_id, video.title);
    if let Some(&(review_kind, ref review)) = rules.reviewed_videos.get(video.video_id)
        && review.channel_id == video.channel_id
        && (classification.kind == Type::Unknown
            || (review_kind == Type::Membership && classification.kind != Type::Membership))
    {
        return Classification {
            kind: review_kind,
            source: ClassificationSource::Reviewed,
        };
    }
    if classification.kind != Type::Unknown {
        return classification;
    }
    if signals.player_members_only {
        return Classification {
            kind: Type::Membership,
            source: ClassificationSource::Player,
        };
    }
    if let Some(decision) = signals.decision
        && decision.kind != Type::Unknown
        && decision.confidence >= MIN_DECISION_CONFIDENCE
    {
        return Classification {
            kind: decision.kind,
            source: ClassificationSource::Gemini,
        };
    }
    classification
}

const fn title_overrides_topic(title_match: TitleMatch, topic_type: Type) -> bool {
    match (title_match.kind, topic_type) {
        (Type::Unknown, _) | (_, Type::Unknown) => false,
        (Type::Membership, kind) => !matches!(kind, Type::Membership),
        (_, Type::Game | Type::Other) => title_overrides_activity(title_match),
        _ => false,
    }
}

const fn title_overrides_activity(title_match: TitleMatch) -> bool {
    match title_match.kind {
        Type::Asmr | Type::Membership | Type::HorseRacing | Type::Watchalong => true,
        Type::Singing | Type::News | Type::Talk => matches!(title_match.strength, Strength::Strong),
        Type::Event => matches!(title_match.strength, Strength::Lead | Strength::Strong),
        Type::Game | Type::Other | Type::Unknown => false,
    }
}

fn classify_topic(rules: &Rules, topic_id: &str) -> Type {
    for part in topic_id.split(',') {
        let topic = normalize_topic(part);
        if !topic.is_empty()
            && let Some(&kind) = rules.topics.get(&topic)
        {
            return kind;
        }
    }
    Type::Unknown
}

fn classify_title(rules: &Rules, title: &str) -> TitleMatch {
    let normalized = normalize_text(title);
    let lead_tag = normalize_text(&first_title_tag(title));
    let reject_scope = if lead_tag.is_empty() {
        normalized.as_str()
    } else {
        lead_tag.as_str()
    };
    if let Some(kind) = classify_by_keyword(&normalized, reject_scope, &lead_tag, &rules.title) {
        return TitleMatch {
            kind,
            strength: Strength::Strong,
        };
    }
    if !lead_tag.is_empty()
        && let Some(kind) = classify_by_keyword(&lead_tag, reject_scope, &lead_tag, &rules.generic)
    {
        return TitleMatch {
            kind,
            strength: Strength::Lead,
        };
    }
    if looks_like_game(rules, &normalized, &lead_tag) {
        return TitleMatch {
            kind: Type::Game,
            strength: Strength::Strong,
        };
    }
    if let Some(kind) = classify_by_keyword(&normalized, &normalized, &lead_tag, &rules.generic) {
        return TitleMatch {
            kind,
            strength: Strength::Generic,
        };
    }
    TitleMatch {
        kind: Type::Unknown,
        strength: Strength::Unknown,
    }
}

fn classify_by_keyword(
    normalized: &str,
    reject_scope: &str,
    lead_tag: &str,
    rules: &[TitleRule],
) -> Option<Type> {
    for rule in rules {
        if reject_scope_matches(reject_scope, &rule.reject_keywords) {
            continue;
        }
        if contains_any_keyword(normalized, &rule.keywords)
            || (!lead_tag.is_empty() && rule.exact_tags.iter().any(|tag| tag == lead_tag))
        {
            return Some(rule.kind);
        }
    }
    None
}

fn reject_scope_matches(reject_scope: &str, keywords: &[String]) -> bool {
    keywords
        .iter()
        .any(|keyword| !keyword.is_empty() && reject_scope.contains(keyword))
}

fn looks_like_game(rules: &Rules, normalized: &str, lead_tag: &str) -> bool {
    if !lead_tag.is_empty() && rules.game_tag.exact.iter().any(|tag| tag == lead_tag) {
        return true;
    }
    if !lead_tag.is_empty()
        && !contains_any_keyword(lead_tag, &rules.game_tag.reject_keywords)
        && (contains_any_keyword(lead_tag, &rules.game_tag.contains)
            || contains_any_keyword(lead_tag, &rules.game_tag.tag_only)
            || has_any_prefix(lead_tag, &rules.game_topic_tags))
    {
        return true;
    }
    contains_any_keyword(normalized, &rules.game_tag.contains)
}

fn has_any_prefix(value: &str, keywords: &[String]) -> bool {
    keywords.iter().any(|keyword| {
        !keyword.is_empty()
            && value.starts_with(keyword)
            && has_keyword_boundary(value, 0, keyword.len())
    })
}

fn first_title_tag(title: &str) -> String {
    let mut tag = String::new();
    let mut tag_idx: Option<usize> = None;
    for (open_delim, close_delim) in TITLE_TAG_DELIMS {
        let Some(open) = title.find(open_delim) else {
            continue;
        };
        if tag_idx.is_some_and(|best| open >= best) {
            continue;
        }
        let rest = &title[open + open_delim.len()..];
        let Some((body, _)) = rest.split_once(close_delim) else {
            continue;
        };
        tag_idx = Some(open);
        body.trim().clone_into(&mut tag);
    }
    tag
}

fn contains_any_keyword(value: &str, keywords: &[String]) -> bool {
    keywords
        .iter()
        .any(|keyword| keyword_matches(value, keyword))
}

fn keyword_matches(value: &str, keyword: &str) -> bool {
    if keyword.is_empty() {
        return false;
    }
    if !keyword.is_ascii() {
        return value.contains(keyword);
    }
    let mut start = 0;
    while start <= value.len() {
        let Some(rel) = value[start..].find(keyword) else {
            return false;
        };
        let match_start = start + rel;
        let match_end = match_start + keyword.len();
        if has_keyword_boundary(value, match_start, match_end) {
            return true;
        }
        let Some(ch) = value[match_start..].chars().next() else {
            return false;
        };
        start = match_start + ch.len_utf8();
    }
    false
}

fn has_keyword_boundary(value: &str, start: usize, end: usize) -> bool {
    if start > 0
        && value[..start]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_ascii_alphanumeric())
    {
        return false;
    }
    if end < value.len()
        && value[end..]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphabetic())
    {
        return false;
    }
    true
}

pub(super) fn normalize_text(value: &str) -> String {
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(value);
    let mapped: String = normalized
        .chars()
        .filter_map(|ch| match ch {
            '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}' => None,
            '\u{2019}' => Some('\''),
            other => Some(other),
        })
        .collect();
    mapped
        .trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
