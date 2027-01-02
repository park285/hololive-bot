use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use serde::Deserialize;

use super::Type;
use icu_normalizer::ComposingNormalizerBorrowed;

pub(super) const RULES_JSON: &str = include_str!("rules.json");

static EMBEDDED: LazyLock<Rules> =
    LazyLock::new(|| parse(RULES_JSON).expect("embedded broadcast type rules are valid"));

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawTitleRule {
    #[serde(rename = "type")]
    kind: Type,
    pub(super) keywords: Vec<String>,
    #[serde(default)]
    pub(super) exact_tags: Vec<String>,
    #[serde(default)]
    reject_keywords: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawGameTagRules {
    reject_keywords: Vec<String>,
    exact: Vec<String>,
    pub(super) contains: Vec<String>,
    #[serde(default)]
    tag_only: Vec<String>,
}

#[derive(Deserialize)]
struct RawRules {
    topics: BTreeMap<String, Type>,
    title_rules: Vec<RawTitleRule>,
    #[serde(default)]
    generic_title_rules: Vec<RawTitleRule>,
    game_title_tag: RawGameTagRules,
    #[serde(default)]
    reviewed_videos: HashMap<String, ReviewEntry>,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct ReviewEntry {
    pub(super) channel_id: String,
    #[serde(rename = "type")]
    pub(super) kind: Type,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TitleRule {
    pub(super) kind: Type,
    pub(super) keywords: Vec<String>,
    pub(super) exact_tags: Vec<String>,
    pub(super) reject_keywords: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GameTagRules {
    pub(super) reject_keywords: Vec<String>,
    pub(super) exact: Vec<String>,
    pub(super) contains: Vec<String>,
    pub(super) tag_only: Vec<String>,
}

#[derive(Clone, Debug)]
pub(super) struct Rules {
    pub(super) topics: HashMap<String, Type>,
    pub(super) title: Vec<TitleRule>,
    pub(super) generic: Vec<TitleRule>,
    pub(super) game_tag: GameTagRules,
    pub(super) reviewed_videos: HashMap<String, ReviewEntry>,
    pub(super) game_topic_tags: Vec<String>,
}

impl Rules {
    pub(super) fn embedded() -> &'static Self {
        &EMBEDDED
    }
}

fn parse(raw: &str) -> Result<Rules, serde_json::Error> {
    let parsed: RawRules = serde_json::from_str(raw)?;
    let topics: HashMap<String, Type> = parsed
        .topics
        .into_iter()
        .map(|(topic, kind)| (normalize_topic(&topic), kind))
        .collect();
    let game_tag = parsed.game_title_tag;
    Ok(Rules {
        title: title_rules(&parsed.title_rules),
        generic: title_rules(&parsed.generic_title_rules),
        game_tag: GameTagRules {
            reject_keywords: normalize_keywords(&game_tag.reject_keywords),
            exact: normalize_keywords(&game_tag.exact),
            contains: normalize_keywords(&game_tag.contains),
            tag_only: normalize_keywords(&game_tag.tag_only),
        },
        reviewed_videos: parsed.reviewed_videos,
        game_topic_tags: build_game_topic_tags(&topics),
        topics,
    })
}

fn title_rules(rules: &[RawTitleRule]) -> Vec<TitleRule> {
    rules
        .iter()
        .map(|rule| TitleRule {
            kind: rule.kind,
            keywords: normalize_keywords(&rule.keywords),
            exact_tags: normalize_keywords(&rule.exact_tags),
            reject_keywords: normalize_keywords(&rule.reject_keywords),
        })
        .collect()
}

fn build_game_topic_tags(topics: &HashMap<String, Type>) -> Vec<String> {
    let tags: Vec<String> = topics
        .iter()
        .filter(|&(_, kind)| *kind == Type::Game)
        .map(|(topic, _)| topic.replace('_', " ").trim_end_matches('.').to_owned())
        .collect();
    normalize_keywords(&tags)
}

fn normalize_keywords(values: &[String]) -> Vec<String> {
    let mut seen = HashSet::with_capacity(values.len());
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        let normalized = normalize_text(value);
        if !normalized.is_empty() && seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    out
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

pub(super) fn normalize_topic(value: &str) -> String {
    normalize_text(value).trim_matches(',').to_owned()
}
