use hololive_shared::httpserver::Payload;
use hololive_shared::{mediatype, strictjson};
use serde::de::DeserializeOwned;

use super::router::Endpoint;

pub(super) struct Call {
    pub endpoint: Endpoint,
    pub param: String,
    pub query: String,
    pub content_type: Option<String>,
    pub payload: Payload,
}

pub(super) enum Body<T> {
    Decoded(T),
    Invalid,
    TooLarge,
}

impl Call {
    pub(super) fn query(&self) -> Query {
        Query::parse(&self.query)
    }

    pub(super) fn json_media(&self) -> bool {
        self.content_type
            .as_deref()
            .and_then(mediatype::essence)
            .is_some_and(|media| media == "application/json")
    }

    pub(super) fn body<T: DeserializeOwned>(&self) -> Body<T> {
        match &self.payload {
            Payload::Read(bytes) => strictjson::decode(bytes).map_or(Body::Invalid, Body::Decoded),
            Payload::TooLarge => Body::TooLarge,
            Payload::Failed => Body::Invalid,
        }
    }

    pub(super) fn decode<T: DeserializeOwned>(&self) -> Option<T> {
        match self.body() {
            Body::Decoded(value) => Some(value),
            Body::Invalid | Body::TooLarge => None,
        }
    }
}

pub(super) struct Query {
    pairs: Vec<(String, String)>,
    pub valid: bool,
}

impl Query {
    fn parse(raw: &str) -> Self {
        let mut pairs = Vec::new();
        let mut valid = true;
        for piece in raw.split('&') {
            if piece.contains(';') {
                valid = false;
                continue;
            }
            if piece.is_empty() {
                continue;
            }
            let (key, value) = piece.split_once('=').unwrap_or((piece, ""));
            match (unescape(key), unescape(value)) {
                (Some(key), Some(value)) => pairs.push((key, value)),
                _ => valid = false,
            }
        }
        Self { pairs, valid }
    }

    pub(super) fn get<'a>(&'a self, key: &'a str) -> &'a str {
        self.values(key).next().unwrap_or_default()
    }

    pub(super) fn values<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.pairs
            .iter()
            .filter(move |(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    pub(super) fn has(&self, key: &str) -> bool {
        self.values(key).next().is_some()
    }

    pub(super) fn single_values_only(&self, allowed: &[&str]) -> bool {
        self.valid
            && self.pairs.len() <= allowed.len()
            && self.pairs.iter().all(|(key, value)| {
                allowed.contains(&key.as_str())
                    && !value.is_empty()
                    && self.values(key).count() == 1
            })
    }

    pub(super) fn keys(&self) -> Vec<&str> {
        let mut keys: Vec<&str> = Vec::new();
        for (name, _) in &self.pairs {
            if !keys.contains(&name.as_str()) {
                keys.push(name);
            }
        }
        keys
    }
}

fn unescape(text: &str) -> Option<String> {
    let mut decoded = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'+' => decoded.push(b' '),
            b'%' => {
                let high = bytes.next().and_then(hex)?;
                let low = bytes.next().and_then(hex)?;
                decoded.push(high << 4 | low);
            }
            other => decoded.push(other),
        }
    }
    String::from_utf8(decoded).ok()
}

const fn hex(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}
