use std::collections::HashMap;
use std::error::Error;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaTypeError {
    NoMediaType,
    ExpectedSlash,
    ExpectedSubtype,
    TrailingContent,
    InvalidParameter,
    DuplicateParameter,
}

impl fmt::Display for MediaTypeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoMediaType => "mime: no media type",
            Self::ExpectedSlash => "mime: expected slash after first token",
            Self::ExpectedSubtype => "mime: expected token after slash",
            Self::TrailingContent => "mime: unexpected content after media subtype",
            Self::InvalidParameter => "mime: invalid media parameter",
            Self::DuplicateParameter => "mime: duplicate parameter name",
        })
    }
}

impl Error for MediaTypeError {}

const fn is_tspecial(c: char) -> bool {
    matches!(
        c,
        '(' | ')' | '<' | '>' | '@' | ',' | ';' | ':' | '\\' | '"' | '/' | '[' | ']' | '?' | '='
    )
}

const fn is_token_char(c: char) -> bool {
    c > ' ' && c < '\u{7f}' && !is_tspecial(c)
}

fn consume_token(v: &str) -> (&str, &str) {
    v.split_at(v.find(|c| !is_token_char(c)).unwrap_or(v.len()))
}

fn consume_quoted(v: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = v.char_indices().skip(1);
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &v[i + 1..])),
            '\r' | '\n' => return None,
            '\\' => match v[i + 1..].chars().next() {
                Some(next) if is_tspecial(next) => {
                    out.push(next);
                    chars.next();
                }
                _ => out.push(c),
            },
            _ => out.push(c),
        }
    }
    None
}

fn consume_value(v: &str) -> Option<(String, &str)> {
    if v.starts_with('"') {
        return consume_quoted(v);
    }
    let (token, rest) = consume_token(v);
    (!token.is_empty()).then(|| (token.to_owned(), rest))
}

struct Param<'a> {
    key: String,
    value: String,
    rest: &'a str,
}

fn consume_param(v: &str) -> Option<Param<'_>> {
    let rest = v.trim_start().strip_prefix(';')?.trim_start();
    let (param, rest) = consume_token(rest);
    if param.is_empty() {
        return None;
    }
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let (value, rest) = consume_value(rest)?;
    Some(Param {
        key: param.to_lowercase(),
        value,
        rest,
    })
}

fn check_disposition(s: &str) -> Result<(), MediaTypeError> {
    let (kind, rest) = consume_token(s);
    if kind.is_empty() {
        return Err(MediaTypeError::NoMediaType);
    }
    if rest.is_empty() {
        return Ok(());
    }
    let rest = rest
        .strip_prefix('/')
        .ok_or(MediaTypeError::ExpectedSlash)?;
    let (subtype, rest) = consume_token(rest);
    if subtype.is_empty() {
        return Err(MediaTypeError::ExpectedSubtype);
    }
    if rest.is_empty() {
        Ok(())
    } else {
        Err(MediaTypeError::TrailingContent)
    }
}

fn check_params(mut rest: &str) -> Result<(), MediaTypeError> {
    let mut seen: HashMap<String, String> = HashMap::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return Ok(());
        }
        let Some(Param {
            key,
            value,
            rest: next,
        }) = consume_param(rest)
        else {
            return if rest.trim() == ";" {
                Ok(())
            } else {
                Err(MediaTypeError::InvalidParameter)
            };
        };
        if seen.get(&key).is_some_and(|old| *old != value) {
            return Err(MediaTypeError::DuplicateParameter);
        }
        seen.insert(key, value);
        rest = next;
    }
}

pub fn media_type(v: &str) -> Result<String, MediaTypeError> {
    let base = v.split(';').next().unwrap_or_default();
    let media_type = base.to_lowercase().trim().to_owned();
    check_disposition(&media_type)?;
    check_params(&v[base.len()..])?;
    Ok(media_type)
}
