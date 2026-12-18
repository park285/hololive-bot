use reqwest::Url;

use super::configuration;
use crate::collecterr::CollectError;

#[derive(Clone, Copy)]
enum Shape {
    Prefix,
    Origin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseUrl(Url);

impl BaseUrl {
    pub fn holodex(raw: &str) -> Result<Self, CollectError> {
        parse(raw, "holodex", Shape::Prefix)
    }

    pub fn official_schedule(raw: &str) -> Result<Self, CollectError> {
        parse(raw, "official schedule", Shape::Origin)
    }

    pub fn join(&self, segments: &[&str]) -> Url {
        let mut url = self.0.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().extend(segments);
        }
        url
    }
}

fn reject(name: &str, problem: &str) -> CollectError {
    configuration(&format!("{name} base URL {problem}"))
}

fn parse(raw: &str, name: &str, shape: Shape) -> Result<BaseUrl, CollectError> {
    let trimmed = raw.trim();
    if trimmed
        .bytes()
        .any(|byte| !(byte.is_ascii_graphic() || byte == b' ') || byte == b'\\')
    {
        return Err(reject(name, "is invalid"));
    }
    if trimmed.contains('%') {
        let problem = if valid_escapes(trimmed) {
            "must not include query, fragment, or escaped path"
        } else {
            "is invalid"
        };
        return Err(reject(name, problem));
    }
    let rest = strip_https(trimmed).ok_or_else(|| reject(name, "must be HTTPS"))?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if authority.contains('@') {
        return Err(reject(name, "must not include userinfo"));
    }
    if authority.is_empty() {
        return Err(reject(name, "must be HTTPS"));
    }
    let url = Url::parse(trimmed).map_err(|_| reject(name, "is invalid"))?;
    if tail.contains(['?', '#']) || !tail.bytes().all(path_byte) {
        return Err(reject(
            name,
            "must not include query, fragment, or escaped path",
        ));
    }
    check_shape(tail, name, shape)?;
    Ok(BaseUrl(url))
}

fn check_shape(path: &str, name: &str, shape: Shape) -> Result<(), CollectError> {
    if path.is_empty() || path == "/" {
        return Ok(());
    }
    match shape {
        Shape::Origin => Err(reject(name, "must be an HTTPS origin")),
        Shape::Prefix if clean_prefix(path) => Ok(()),
        Shape::Prefix => Err(reject(name, "path prefix is invalid")),
    }
}

fn clean_prefix(path: &str) -> bool {
    path.strip_prefix('/').is_some_and(|inner| {
        inner
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
    })
}

fn strip_https(text: &str) -> Option<&str> {
    let scheme = text.get(..8)?;
    scheme.eq_ignore_ascii_case("https://").then(|| &text[8..])
}

const fn path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'@'
                | b'/'
        )
}

fn valid_escapes(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.iter().enumerate().all(|(index, byte)| {
        *byte != b'%'
            || bytes
                .get(index + 1..index + 3)
                .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
    })
}
