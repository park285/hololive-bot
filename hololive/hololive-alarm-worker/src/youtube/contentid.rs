use std::fmt;

use hololive_shared::contracts::youtube::OutboxKind;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::hex;

#[cfg(test)]
mod tests;

pub const MAX_LOGICAL_ID_CHARS: usize = 50;
pub const MAX_ROOM_ID_CHARS: usize = 100;

const SHORT_PREFIX: &str = "short:";
const COMMUNITY_PREFIX: &str = "community:";
const COMMUNITY_POST_PATH: &str = "post/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Empty,
    TooLong,
    PrefixMismatch,
    InvalidPayload,
    Mismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdentityError {
    pub kind: OutboxKind,
    pub field: &'static str,
    pub reason: Reason,
}

impl IdentityError {
    const fn new(kind: OutboxKind, field: &'static str, reason: Reason) -> Self {
        Self {
            kind,
            field,
            reason,
        }
    }
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let field = self.field;
        match self.reason {
            Reason::Empty => write!(f, "canonical youtube content id: {field} is empty"),
            Reason::TooLong => write!(f, "canonical youtube content id: {field} is too long"),
            Reason::PrefixMismatch => {
                write!(f, "canonical youtube content id: {field} prefix mismatch")
            }
            Reason::InvalidPayload => {
                f.write_str("canonical youtube content id: payload is invalid")
            }
            Reason::Mismatch => write!(f, "canonical youtube content id: {field} mismatch"),
        }
    }
}

impl std::error::Error for IdentityError {}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LogicalKey {
    pub kind: OutboxKind,
    pub logical_id: String,
    pub room_id: String,
}

impl LogicalKey {
    pub fn new(kind: OutboxKind, resource_id: &str, room_id: &str) -> Result<Self, IdentityError> {
        let logical_id = logical_id(kind, resource_id)?;
        let room_id = room_id.trim();
        bounded(kind, "room id", room_id, MAX_ROOM_ID_CHARS)?;
        Ok(Self {
            kind,
            logical_id,
            room_id: room_id.to_owned(),
        })
    }

    pub fn for_delivery(
        kind: OutboxKind,
        content_id: &str,
        payload: &str,
        room_id: &str,
    ) -> Result<Self, IdentityError> {
        Self::new(
            kind,
            &delivery_logical_id(kind, content_id, payload)?,
            room_id,
        )
    }

    pub fn hash(&self) -> String {
        let digest = Sha256::new()
            .chain_update(self.kind.label())
            .chain_update([0])
            .chain_update(&self.logical_id)
            .chain_update([0])
            .chain_update(&self.room_id)
            .finalize();
        hex(&digest[..16])
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PayloadIdentity {
    #[serde(rename = "canonical_post_id")]
    canonical: Option<String>,
    #[serde(rename = "post_id")]
    _post: Option<String>,
    #[serde(rename = "video_id")]
    _video: Option<String>,
}

pub fn delivery_logical_id(
    kind: OutboxKind,
    content_id: &str,
    payload: &str,
) -> Result<String, IdentityError> {
    if !matches!(kind, OutboxKind::NewShort | OutboxKind::CommunityPost) {
        return logical_id(kind, content_id);
    }
    if payload.trim().is_empty() {
        return Err(IdentityError::new(kind, "payload", Reason::Empty));
    }
    let identity = serde_json::from_str::<Option<PayloadIdentity>>(payload)
        .map_err(|_| IdentityError::new(kind, "payload", Reason::InvalidPayload))?
        .unwrap_or_default();
    let content = logical_id(kind, content_id)?;
    let canonical = logical_id(kind, identity.canonical.as_deref().unwrap_or_default())?;
    if content != canonical {
        return Err(IdentityError::new(
            kind,
            "payload identity",
            Reason::Mismatch,
        ));
    }
    Ok(canonical)
}

pub fn logical_id(kind: OutboxKind, resource_id: &str) -> Result<String, IdentityError> {
    let logical = match kind {
        OutboxKind::NewShort => format!("{SHORT_PREFIX}{}", short_video_id(resource_id)?),
        OutboxKind::CommunityPost => {
            format!("{COMMUNITY_PREFIX}{}", community_post_id(resource_id)?)
        }
        OutboxKind::NewVideo | OutboxKind::LiveStream => resource_id.trim().to_owned(),
    };
    bounded(kind, "logical id", &logical, MAX_LOGICAL_ID_CHARS)?;
    Ok(logical)
}

pub fn short_video_id(raw: &str) -> Result<String, IdentityError> {
    let kind = OutboxKind::NewShort;
    let error = |reason| IdentityError::new(kind, "short video id", reason);
    let mut value = raw.trim();
    if value.is_empty() {
        return Err(error(Reason::Empty));
    }
    if let Some(rest) = value.strip_prefix(SHORT_PREFIX) {
        value = rest.trim();
    } else if value.starts_with(COMMUNITY_PREFIX) {
        return Err(error(Reason::PrefixMismatch));
    }
    if value.is_empty() {
        return Err(error(Reason::Empty));
    }
    if has_known_prefix(value) {
        return Err(error(Reason::PrefixMismatch));
    }
    Ok(value.to_owned())
}

pub fn community_post_id(raw: &str) -> Result<String, IdentityError> {
    let kind = OutboxKind::CommunityPost;
    let error = |reason| IdentityError::new(kind, "community post id", reason);
    let mut value = raw.trim();
    if value.is_empty() {
        return Err(error(Reason::Empty));
    }
    if let Some(rest) = value.strip_prefix(COMMUNITY_PREFIX) {
        value = rest.trim();
    } else if value.starts_with(SHORT_PREFIX) {
        return Err(error(Reason::PrefixMismatch));
    }
    let value = community_candidate(value);
    if value.is_empty() {
        return Err(error(Reason::Empty));
    }
    if has_known_prefix(&value) {
        return Err(error(Reason::PrefixMismatch));
    }
    Ok(value)
}

fn community_candidate(value: &str) -> String {
    let normalized = value.replace("\\/", "/");
    let normalized = normalized.trim();
    if normalized.is_empty() {
        return String::new();
    }
    post_segment(normalized).map_or_else(|| normalized.to_owned(), |post| post.trim().to_owned())
}

fn post_segment(text: &str) -> Option<&str> {
    let starts = std::iter::once(0).chain(text.match_indices('/').map(|(index, _)| index + 1));
    starts
        .filter_map(|start| text[start..].strip_prefix(COMMUNITY_POST_PATH))
        .map(|rest| {
            let end = rest.find(['"', '?', '#', '&', '/']).unwrap_or(rest.len());
            &rest[..end]
        })
        .find(|segment| !segment.is_empty())
}

fn bounded(
    kind: OutboxKind,
    field: &'static str,
    value: &str,
    max: usize,
) -> Result<(), IdentityError> {
    if value.is_empty() {
        return Err(IdentityError::new(kind, field, Reason::Empty));
    }
    if value.chars().count() > max {
        return Err(IdentityError::new(kind, field, Reason::TooLong));
    }
    Ok(())
}

fn has_known_prefix(value: &str) -> bool {
    value.starts_with(SHORT_PREFIX) || value.starts_with(COMMUNITY_PREFIX)
}
