use hololive_shared::httpserver::Payload;
use hololive_shared::strictjson;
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
            .and_then(media_type)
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
    Some(String::from_utf8_lossy(&decoded).into_owned())
}

const fn hex(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

fn media_type(value: &str) -> Option<String> {
    let (base, mut rest) = value
        .split_once(';')
        .map_or((value, ""), |(base, _)| (base, &value[base.len()..]));
    let media = base.to_lowercase().trim().to_owned();
    let (kind, after) = token(&media);
    if kind.is_empty() {
        return None;
    }
    if !after.is_empty() {
        let subtype = after.strip_prefix('/')?;
        let (subtype, trailing) = token(subtype);
        if subtype.is_empty() || !trailing.is_empty() {
            return None;
        }
    }
    let mut names: Vec<String> = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let Some((name, remainder)) = parameter(rest) else {
            if rest.trim() == ";" {
                break;
            }
            return None;
        };
        if names.contains(&name) {
            return None;
        }
        names.push(name);
        rest = remainder;
    }
    Some(media)
}

fn parameter(text: &str) -> Option<(String, &str)> {
    let rest = text.trim_start().strip_prefix(';')?.trim_start();
    let (name, rest) = token(rest);
    if name.is_empty() {
        return None;
    }
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let remainder = value(rest)?;
    Some((name.to_lowercase(), remainder))
}

fn value(text: &str) -> Option<&str> {
    let Some(quoted) = text.strip_prefix('"') else {
        let (value, rest) = token(text);
        return (!value.is_empty()).then_some(rest);
    };
    let mut escaped = false;
    for (index, character) in quoted.char_indices() {
        match character {
            '"' if !escaped => return Some(&quoted[index + 1..]),
            '\\' if !escaped => escaped = true,
            '\r' | '\n' => return None,
            _ => escaped = false,
        }
    }
    None
}

fn token(text: &str) -> (&str, &str) {
    let end = text
        .find(|character: char| !is_token(character))
        .unwrap_or(text.len());
    text.split_at(end)
}

fn is_token(character: char) -> bool {
    character.is_ascii_graphic() && !"()<>@,;:\\\"/[]?=".contains(character)
}
