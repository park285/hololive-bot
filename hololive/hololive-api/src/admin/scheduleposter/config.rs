use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

const DEFAULT_POLL_SECONDS: i64 = 3600;
const DEFAULT_LOCATION: &str = "global";
const MAX_CONFIG_BYTES: u64 = 64 << 10;
const MAX_GLOSSARY_TERMS: usize = 200;
const MAX_GLOSSARY_RUNES: usize = 80;
const MAX_THUMBNAIL_VIDEOS: usize = 5;
const MAX_TARGETS: usize = 20;
const MIN_POLL_SECONDS: i64 = 600;
const MAX_POLL_SECONDS: i64 = 86400;
pub const HYDROGEN_MODEL: &str = "gemini-4-hydrogen";
pub const NEON_MODEL: &str = "gemini-4-neon";
pub const CARBON_MODEL: &str = "gemini-4-carbon";
const DEFAULT_ROWS_TIMEOUT: i64 = 180;
const DEFAULT_EXTRACT_TIMEOUT: i64 = 900;
const MIN_ROWS_TIMEOUT: i64 = 30;
const MAX_ROWS_TIMEOUT: i64 = 900;
const MAX_ROWS_TEMPERATURE: f32 = 2.0;
const MIN_CHANGE_POLL_SECONDS: i64 = 300;
const MAX_CHANGE_POLL_SECONDS: i64 = 86400;
const DEFAULT_SCHEDULE_INFO_MIN: f64 = 0.7;
const MIN_SCHEDULE_INFO_MIN: f64 = 0.01;
const MAX_SCHEDULE_INFO_MIN: f64 = 0.99;

fn pattern(expression: &str) -> Regex {
    Regex::new(expression).expect("config pattern compiles")
}

static X_USER_ID: LazyLock<Regex> = LazyLock::new(|| pattern("^[1-9][0-9]{0,19}$"));
static CHANNEL_ID: LazyLock<Regex> = LazyLock::new(|| pattern("^UC[a-zA-Z0-9_-]{22}$"));
static PROJECT: LazyLock<Regex> = LazyLock::new(|| pattern("^[a-z][a-z0-9-]{4,28}[a-z0-9]$"));
static LOCATION: LazyLock<Regex> = LazyLock::new(|| pattern("^[a-z0-9-]{1,40}$"));
static MODEL: LazyLock<Regex> = LazyLock::new(|| pattern("^[a-z0-9][a-z0-9.-]{0,79}$"));
pub(super) static VIDEO_ID: LazyLock<Regex> = LazyLock::new(|| pattern("^[A-Za-z0-9_-]{11}$"));

#[derive(Debug)]
pub enum ConfigError {
    Disabled,
    NotAbsolute,
    Open(io::Error),
    Read,
    InvalidJson(serde_json::Error),
    Invalid(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => f.write_str("schedule poster collection disabled"),
            Self::NotAbsolute => f.write_str("schedule poster config path must be absolute"),
            Self::Open(_) => f.write_str("open schedule poster config"),
            Self::Read => f.write_str("read schedule poster config failed or too large"),
            Self::InvalidJson(_) => f.write_str("invalid schedule poster config JSON"),
            Self::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Open(error) => Some(error),
            Self::InvalidJson(error) => Some(error),
            _ => None,
        }
    }
}

fn invalid(message: impl Into<String>) -> ConfigError {
    ConfigError::Invalid(message.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThinkingLevel {
    Minimal,
    Low,
    Medium,
    High,
}

impl ThinkingLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "MINIMAL",
            Self::Low => "LOW",
            Self::Medium => "MEDIUM",
            Self::High => "HIGH",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "MINIMAL" => Some(Self::Minimal),
            "LOW" => Some(Self::Low),
            "MEDIUM" => Some(Self::Medium),
            "HIGH" => Some(Self::High),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowStageConfig {
    pub model: String,
    pub thinking_level: ThinkingLevel,
    pub temperature: Option<f32>,
    pub timeout_seconds: i64,
}

impl RowStageConfig {
    pub const fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_seconds.unsigned_abs())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecideConfig {
    pub schedule_info_min: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowsConfig {
    pub extract: RowStageConfig,
    pub translate: RowStageConfig,
    pub matching: RowStageConfig,
    pub decide: DecideConfig,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranslationConfig {
    pub project: String,
    pub location: String,
    pub glossary: BTreeMap<String, String>,
    pub rows: RowsConfig,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    #[serde(default)]
    pub x_user_id: String,
    pub channel_id: String,
    #[serde(default)]
    pub youtube_community: bool,
    #[serde(default)]
    pub youtube_thumbnail_video_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub poll_seconds: i64,
    pub change_poll_seconds: i64,
    pub targets: Vec<Target>,
    pub translation: TranslationConfig,
}

impl Config {
    pub const fn poll_interval(&self) -> Duration {
        Duration::from_secs(self.poll_seconds.unsigned_abs())
    }

    pub const fn change_poll_interval(&self) -> Duration {
        Duration::from_secs(self.change_poll_seconds.unsigned_abs())
    }

    pub fn from_json(raw: &[u8]) -> Result<Self, ConfigError> {
        let given: Value = serde_json::from_slice(raw).map_err(ConfigError::InvalidJson)?;
        let mut merged = defaults();
        merge(&mut merged, given);
        let raw: RawConfig = serde_json::from_value(merged).map_err(ConfigError::InvalidJson)?;
        raw.validate()
    }
}

pub fn load_config(path: &str) -> Result<Config, ConfigError> {
    if path.is_empty() {
        return Err(ConfigError::Disabled);
    }
    if !Path::new(path).is_absolute() {
        return Err(ConfigError::NotAbsolute);
    }
    let file = File::open(path).map_err(ConfigError::Open)?;
    let mut raw = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|_| ConfigError::Read)?;
    if raw.len() as u64 > MAX_CONFIG_BYTES {
        return Err(ConfigError::Read);
    }
    Config::from_json(&raw)
}

fn stage_defaults(model: &str, thinking_level: &str, timeout_seconds: i64) -> Value {
    json!({"model": model, "thinking_level": thinking_level, "temperature": null, "timeout_seconds": timeout_seconds})
}

fn defaults() -> Value {
    json!({
        "poll_seconds": DEFAULT_POLL_SECONDS,
        "change_poll_seconds": 0,
        "targets": [],
        "translation": {
            "project": "",
            "location": DEFAULT_LOCATION,
            "glossary": {},
            "rows": {
                "extract": stage_defaults(CARBON_MODEL, "LOW", DEFAULT_EXTRACT_TIMEOUT),
                "translate": stage_defaults(NEON_MODEL, "MEDIUM", DEFAULT_ROWS_TIMEOUT),
                "match": stage_defaults(HYDROGEN_MODEL, "LOW", DEFAULT_ROWS_TIMEOUT),
                "decide": {"schedule_info_min": DEFAULT_SCHEDULE_INFO_MIN},
            },
        },
    })
}

fn merge(into: &mut Value, given: Value) {
    match (into, given) {
        (Value::Object(base), Value::Object(given)) => {
            for (key, value) in given {
                match base.get_mut(&key) {
                    Some(slot) => merge(slot, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (slot, given) => *slot = given,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStage {
    model: String,
    thinking_level: String,
    temperature: Option<f32>,
    timeout_seconds: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDecide {
    schedule_info_min: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRows {
    extract: RawStage,
    translate: RawStage,
    #[serde(rename = "match")]
    matching: RawStage,
    decide: RawDecide,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTranslation {
    project: String,
    location: String,
    glossary: BTreeMap<String, String>,
    rows: RawRows,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    poll_seconds: i64,
    change_poll_seconds: i64,
    targets: Vec<Target>,
    translation: RawTranslation,
}

impl RawStage {
    fn validate(self, stage: &str) -> Result<RowStageConfig, ConfigError> {
        let thinking_level = ThinkingLevel::parse(&self.thinking_level).ok_or_else(|| {
            invalid(format!(
                "schedule poster rows.{stage} thinking_level must be MINIMAL, LOW, MEDIUM or HIGH"
            ))
        })?;
        let temperature_ok = self
            .temperature
            .is_none_or(|value| (0.0..=MAX_ROWS_TEMPERATURE).contains(&value));
        if !MODEL.is_match(&self.model)
            || !(MIN_ROWS_TIMEOUT..=MAX_ROWS_TIMEOUT).contains(&self.timeout_seconds)
            || !temperature_ok
        {
            return Err(invalid(format!(
                "schedule poster rows.{stage} requires a model, a {MIN_ROWS_TIMEOUT}-{MAX_ROWS_TIMEOUT} second timeout and a 0-{MAX_ROWS_TEMPERATURE} temperature"
            )));
        }
        Ok(RowStageConfig {
            model: self.model,
            thinking_level,
            temperature: self.temperature,
            timeout_seconds: self.timeout_seconds,
        })
    }
}

impl RawRows {
    fn validate(self) -> Result<RowsConfig, ConfigError> {
        let extract = self.extract.validate("extract")?;
        let translate = self.translate.validate("translate")?;
        let matching = self.matching.validate("match")?;
        let minimum = self.decide.schedule_info_min;
        if !(MIN_SCHEDULE_INFO_MIN..=MAX_SCHEDULE_INFO_MIN).contains(&minimum) {
            return Err(invalid(format!(
                "schedule poster rows.decide.schedule_info_min must be {MIN_SCHEDULE_INFO_MIN:.2}-{MAX_SCHEDULE_INFO_MIN:.2}"
            )));
        }
        Ok(RowsConfig {
            extract,
            translate,
            matching,
            decide: DecideConfig {
                schedule_info_min: minimum,
            },
        })
    }
}

impl RawConfig {
    fn validate(self) -> Result<Config, ConfigError> {
        if self.targets.is_empty()
            || self.targets.len() > MAX_TARGETS
            || !(MIN_POLL_SECONDS..=MAX_POLL_SECONDS).contains(&self.poll_seconds)
        {
            return Err(invalid(
                "schedule poster requires 1-20 targets and a 600-86400 second interval",
            ));
        }
        if !valid_change_poll(self.change_poll_seconds) {
            return Err(invalid(format!(
                "schedule poster change_poll_seconds must be 0 or {MIN_CHANGE_POLL_SECONDS}-{MAX_CHANGE_POLL_SECONDS}"
            )));
        }
        validate_targets(&self.targets)?;
        let translation = self.translation;
        if !PROJECT.is_match(&translation.project) || !LOCATION.is_match(&translation.location) {
            return Err(invalid(
                "schedule poster translation requires project and location",
            ));
        }
        let rows = translation.rows.validate()?;
        validate_glossary(&translation.glossary)?;
        Ok(Config {
            poll_seconds: self.poll_seconds,
            change_poll_seconds: self.change_poll_seconds,
            targets: self.targets,
            translation: TranslationConfig {
                project: translation.project,
                location: translation.location,
                glossary: translation.glossary,
                rows,
            },
        })
    }
}

const fn valid_change_poll(seconds: i64) -> bool {
    seconds == 0 || (seconds >= MIN_CHANGE_POLL_SECONDS && seconds <= MAX_CHANGE_POLL_SECONDS)
}

fn validate_glossary(glossary: &BTreeMap<String, String>) -> Result<(), ConfigError> {
    if glossary.len() > MAX_GLOSSARY_TERMS {
        return Err(invalid(format!(
            "schedule poster glossary allows at most {MAX_GLOSSARY_TERMS} terms"
        )));
    }
    if glossary
        .iter()
        .any(|(term, translated)| !glossary_text(term) || !glossary_text(translated))
    {
        return Err(invalid(
            "schedule poster glossary terms must be 1-80 characters without control characters",
        ));
    }
    Ok(())
}

fn validate_targets(targets: &[Target]) -> Result<(), ConfigError> {
    let mut users = std::collections::HashSet::new();
    let mut videos = std::collections::HashSet::new();
    for target in targets {
        let youtube = target.youtube_community || !target.youtube_thumbnail_video_ids.is_empty();
        let valid_user = (target.x_user_id.is_empty() && youtube)
            || (X_USER_ID.is_match(&target.x_user_id) && !users.contains(&target.x_user_id));
        if !valid_user || !CHANNEL_ID.is_match(&target.channel_id) {
            return Err(invalid("invalid or duplicate schedule poster target"));
        }
        if !target.x_user_id.is_empty() {
            users.insert(target.x_user_id.clone());
        }
        if target.youtube_thumbnail_video_ids.len() > MAX_THUMBNAIL_VIDEOS {
            return Err(invalid(format!(
                "schedule poster target allows at most {MAX_THUMBNAIL_VIDEOS} thumbnail videos"
            )));
        }
        for video_id in &target.youtube_thumbnail_video_ids {
            if !VIDEO_ID.is_match(video_id) || !videos.insert(video_id.clone()) {
                return Err(invalid(
                    "invalid or duplicate schedule poster thumbnail video ID",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn glossary_text(text: &str) -> bool {
    let count = text.trim().chars().count();
    count > 0 && count <= MAX_GLOSSARY_RUNES && !text.chars().any(char::is_control)
}
