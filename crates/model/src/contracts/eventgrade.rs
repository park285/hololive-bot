use hololive_shared::rfc3339::Timestamp;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[cfg(test)]
mod tests;

pub const SCHEMA_VERSION: i16 = 1;
pub const BOARD_KIND_SCORE: &str = "marathon_score";
pub const KIND_CATALOG: &str = "catalog";
pub const KIND_CUTOFF: &str = "cutoff";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chapter {
    pub event_id: String,
    pub chapter_id: String,
    pub event_type: String,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    pub event_ends_at: Timestamp,
    pub reveals_at: Timestamp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Binding {
    pub event_id: String,
    pub chapter_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Score(pub i64);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rank {
    pub rank: i32,
    pub score: Option<Score>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CatalogObservation {
    pub chapters: Vec<Chapter>,
    pub bindings: Vec<Binding>,
    pub conflicts: Vec<String>,
    pub quarantine_missing: bool,
}

impl CatalogObservation {
    pub fn decode(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        hololive_shared::strictjson::decode(bytes)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CutoffObservation {
    pub event_id: String,
    pub chapter_id: String,
    pub board_kind: String,
    #[serde(rename = "final")]
    pub is_final: Option<bool>,
    pub ranks: Vec<Rank>,
}

impl CutoffObservation {
    pub fn decode(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        hololive_shared::strictjson::decode(bytes)
    }
}

impl Serialize for Score {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Score {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        json_integer(&text)
            .map(Self)
            .ok_or_else(|| D::Error::custom(format!("score {text:?} is not a quoted JSON integer")))
    }
}

fn json_integer(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let canonical = digits == "0"
        || (digits.starts_with(|first: char| matches!(first, '1'..='9'))
            && digits.bytes().all(|byte| byte.is_ascii_digit()));
    canonical.then(|| text.parse().ok()).flatten()
}
