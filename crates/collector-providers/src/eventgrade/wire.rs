use hololive_model::contracts::eventgrade::{Binding, Chapter, Rank, Score};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;

pub const PROTOCOL_VERSION: i64 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BorderQuery {
    pub region: String,
    pub event_id: String,
    pub chapter_id: String,
    pub final_after: Timestamp,
    pub binding_observed_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogResponse {
    pub version: i64,
    pub region: String,
    pub chapters: Option<Vec<WireChapter>>,
    pub bindings: Option<Vec<WireBinding>>,
    pub conflicts: Option<Vec<String>>,
    pub quarantine_pending: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BorderResponse {
    pub version: i64,
    pub border: WireBorder,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireBorder {
    pub region: String,
    pub event_id: String,
    pub chapter_id: String,
    pub board_kind: String,
    pub started_at: Timestamp,
    pub observed_at: Timestamp,
    #[serde(rename = "final")]
    pub is_final: Option<bool>,
    pub ranks: Option<Vec<WireRank>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WireChapter {
    pub event_id: String,
    pub chapter_id: String,
    pub event_type: String,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    pub event_ends_at: Timestamp,
    pub reveals_at: Timestamp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WireBinding {
    pub event_id: String,
    pub chapter_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WireRank {
    pub rank: i32,
    pub score: Option<Score>,
}

impl From<WireChapter> for Chapter {
    fn from(wire: WireChapter) -> Self {
        Self {
            event_id: wire.event_id,
            chapter_id: wire.chapter_id,
            event_type: wire.event_type,
            starts_at: wire.starts_at,
            ends_at: wire.ends_at,
            event_ends_at: wire.event_ends_at,
            reveals_at: wire.reveals_at,
        }
    }
}

impl From<WireBinding> for Binding {
    fn from(wire: WireBinding) -> Self {
        Self {
            event_id: wire.event_id,
            chapter_id: wire.chapter_id,
        }
    }
}

impl From<WireRank> for Rank {
    fn from(wire: WireRank) -> Self {
        Self {
            rank: wire.rank,
            score: wire.score,
        }
    }
}

#[cfg(test)]
mod tests;
