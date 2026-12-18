use std::time::SystemTime;

use hololive_model::contracts::sourceobservation::{
    ChannelListCoverageV1, CoverageRelation, ObservationKind, ShortsListCoverageV1, sha256_hex,
};
use hololive_model::youtube::timestamp;
use hololive_youtube_canonical::model;
use serde::Serialize;

use super::Entity;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Coverage {
    #[default]
    Empty,
    Videos(ChannelListCoverageV1),
    Shorts(ShortsListCoverageV1),
}

#[derive(Debug, thiserror::Error)]
pub enum CoverageError {
    #[error(
        "decode {} coverage",
        if *kind == ObservationKind::ShortsList { "shorts" } else { "video" }
    )]
    Decode {
        kind: ObservationKind,
        #[source]
        source: serde_json::Error,
    },
    #[error("content coverage is empty")]
    Empty,
}

impl Coverage {
    pub fn parse(kind: ObservationKind, raw: &[u8]) -> Result<Self, CoverageError> {
        let decode = |source| CoverageError::Decode { kind, source };
        if kind == ObservationKind::ShortsList {
            return serde_json::from_slice(raw)
                .map(Self::Shorts)
                .map_err(decode);
        }
        serde_json::from_slice(raw)
            .map(Self::Videos)
            .map_err(decode)
    }

    pub fn to_json(&self) -> Result<Vec<u8>, CoverageError> {
        let encoded = match self {
            Self::Videos(videos) => serde_json::to_vec(videos),
            Self::Shorts(shorts) => serde_json::to_vec(shorts),
            Self::Empty => return Err(CoverageError::Empty),
        };
        encoded.map_err(|_| CoverageError::Empty)
    }

    pub(super) fn covers(&self, entity: &Entity) -> bool {
        match self {
            Self::Videos(videos) => videos.covers_publication(
                &entity.channel_id,
                entity.published_at.and_then(model::timestamp),
                entity.scheduled_for.and_then(model::timestamp),
            ),
            Self::Shorts(shorts) => shorts.covers_channel(&entity.channel_id),
            Self::Empty => false,
        }
    }

    pub(super) fn relation_to(&self, evidence: &Self) -> CoverageRelation {
        match (self, evidence) {
            (Self::Videos(stored), Self::Videos(evidence)) => stored.relate(evidence),
            (Self::Shorts(stored), Self::Shorts(evidence)) => stored.relate(evidence),
            _ => CoverageRelation::Disjoint,
        }
    }

    pub(super) fn channel_id(&self) -> Option<&str> {
        match self {
            Self::Videos(videos) => Some(&videos.channel_id),
            Self::Shorts(shorts) => Some(&shorts.channel_id),
            Self::Empty => None,
        }
    }
}

#[derive(Serialize)]
struct DigestPayload<'a> {
    title: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    published_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scheduled_for: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_premiere: Option<bool>,
}

fn formatted(at: Option<SystemTime>) -> Option<String> {
    at.map(timestamp::format)
}

pub(super) fn value_digest(entity: &Entity) -> String {
    let payload = DigestPayload {
        title: &entity.title,
        published_at: formatted(entity.published_at),
        scheduled_for: formatted(entity.scheduled_for),
        is_premiere: entity.is_premiere,
    };
    serde_json::to_vec(&payload).map_or_else(|_| String::new(), |encoded| sha256_hex(&encoded))
}
