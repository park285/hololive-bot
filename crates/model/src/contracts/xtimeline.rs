use hololive_shared::rfc3339::Timestamp;
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

pub const SCHEMA_VERSION: i16 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Author {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quote {
    pub author: Author,
    pub posted_at: Timestamp,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Post {
    pub id: String,
    pub author: Author,
    pub posted_at: Timestamp,
    pub text: String,
    pub reply: bool,
    pub photos: Vec<String>,
    pub quote: Option<Quote>,
}
