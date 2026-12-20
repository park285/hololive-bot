use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use serde::Deserialize;

use super::Type;
use super::classify::normalize_text;
use super::review::{ReviewError, VideoReview, validate_video_reviews};

const RULES_JSON: &str = include_str!("rules.json");

static EMBEDDED: LazyLock<Rules> = LazyLock::new(|| {
    Rules::from_json(RULES_JSON).expect("embedded broadcast type rules are valid")
});

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTitleRule {
    #[serde(rename = "type")]
    kind: String,
    keywords: Vec<String>,
    #[serde(default)]
    exact_tags: Vec<String>,
    #[serde(default)]
    reject_keywords: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGameTagRules {
    reject_keywords: Vec<String>,
    exact: Vec<String>,
    contains: Vec<String>,
    #[serde(default)]
    tag_only: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRules {
    version: String,
    #[serde(default)]
    source_notes: Vec<String>,
    topics: BTreeMap<String, String>,
    title_rules: Vec<RawTitleRule>,
    #[serde(default)]
    generic_title_rules: Vec<RawTitleRule>,
    game_title_tag: RawGameTagRules,
    #[serde(default)]
    reviewed_videos: BTreeMap<String, VideoReview>,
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
pub struct Rules {
    pub(super) topics: HashMap<String, Type>,
    pub(super) title: Vec<TitleRule>,
    pub(super) generic: Vec<TitleRule>,
    pub(super) game_tag: GameTagRules,
    pub(super) reviewed_videos: HashMap<String, (Type, VideoReview)>,
    pub(super) game_topic_tags: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum RulesError {
    #[error("decode broadcast type rules: {0}")]
    Json(#[from] serde_json::Error),
    #[error("missing version")]
    MissingVersion,
    #[error("topic {topic:?} uses unknown type {kind:?}")]
    UnknownTopicType { topic: String, kind: String },
    #[error("{section} uses unknown type {kind:?}")]
    UnknownRuleType { section: &'static str, kind: String },
    #[error("{section} {kind:?} has no keywords or exact tags")]
    EmptyRule { section: &'static str, kind: String },
    #[error("validate broadcast video reviews: {0}")]
    Review(#[from] ReviewError),
}

impl Rules {
    pub(super) fn embedded() -> &'static Self {
        &EMBEDDED
    }

    pub fn from_json(raw: &str) -> Result<Self, RulesError> {
        let parsed: RawRules = serde_json::from_str(raw)?;
        let _ = &parsed.source_notes;
        if parsed.version.trim().is_empty() {
            return Err(RulesError::MissingVersion);
        }
        let topics = parse_topics(parsed.topics)?;
        let title_rules = parse_rule_set("title rule", parsed.title_rules)?;
        let generic = parse_rule_set("generic title rule", parsed.generic_title_rules)?;
        let reviews = validate_video_reviews(&parsed.reviewed_videos)?;
        let game_topic_tags = build_game_topic_tags(&topics);
        let game_tag = GameTagRules {
            reject_keywords: normalize_keywords(&parsed.game_title_tag.reject_keywords),
            exact: normalize_title_tags(&parsed.game_title_tag.exact),
            contains: normalize_keywords(&parsed.game_title_tag.contains),
            tag_only: normalize_keywords(&parsed.game_title_tag.tag_only),
        };
        Ok(Self {
            topics,
            title: title_rules,
            generic,
            game_tag,
            reviewed_videos: reviews.into_iter().collect(),
            game_topic_tags,
        })
    }
}

fn parse_topics(raw: BTreeMap<String, String>) -> Result<HashMap<String, Type>, RulesError> {
    let mut topics = HashMap::with_capacity(raw.len());
    for (topic, kind_code) in raw {
        let kind = Type::from_code(&kind_code).ok_or_else(|| RulesError::UnknownTopicType {
            topic: topic.clone(),
            kind: kind_code,
        })?;
        topics.insert(normalize_topic(&topic), kind);
    }
    Ok(topics)
}

fn parse_rule_set(
    section: &'static str,
    rules: Vec<RawTitleRule>,
) -> Result<Vec<TitleRule>, RulesError> {
    let mut out = Vec::with_capacity(rules.len());
    for rule in rules {
        let kind = Type::from_code(&rule.kind).ok_or_else(|| RulesError::UnknownRuleType {
            section,
            kind: rule.kind.clone(),
        })?;
        if rule.keywords.is_empty() && rule.exact_tags.is_empty() {
            return Err(RulesError::EmptyRule {
                section,
                kind: rule.kind,
            });
        }
        out.push(TitleRule {
            kind,
            keywords: normalize_keywords(&rule.keywords),
            exact_tags: normalize_title_tags(&rule.exact_tags),
            reject_keywords: normalize_keywords(&rule.reject_keywords),
        });
    }
    Ok(out)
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

fn normalize_title_tags(values: &[String]) -> Vec<String> {
    values
        .iter()
        .map(|value| normalize_text(value))
        .filter(|value| !value.is_empty())
        .collect()
}

pub(super) fn normalize_topic(value: &str) -> String {
    normalize_text(value).trim_matches(',').to_owned()
}
