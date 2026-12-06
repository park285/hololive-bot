#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::error::Error;
use std::fmt;

use crate::strictjson::GO_SYNTAX;

pub const CANONICAL_JSON_PROFILE_V1: &str = "source-observation-canonical-json-v1";
pub const MAX_PAYLOAD_BYTES: usize = 1 << 20;
const MAX_SAFE_INTEGER: &str = "9007199254740991";
const HEX: &[u8; 16] = b"0123456789abcdef";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanonicalError {
    Empty,
    TooLarge,
    CanonicalTooLarge,
    Invalid,
}

impl fmt::Display for CanonicalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("payload is empty"),
            Self::TooLarge => write!(
                formatter,
                "canonical JSON size exceeds limit: payload exceeds {MAX_PAYLOAD_BYTES} bytes"
            ),
            Self::CanonicalTooLarge => write!(
                formatter,
                "canonical JSON size exceeds limit: canonical payload exceeds {MAX_PAYLOAD_BYTES} bytes"
            ),
            Self::Invalid => formatter.write_str("decode json: input is not canonicalizable JSON"),
        }
    }
}

impl Error for CanonicalError {}

pub fn canonicalize_json(raw: &[u8]) -> Result<String, CanonicalError> {
    if raw.is_empty() {
        return Err(CanonicalError::Empty);
    }
    if raw.len() > MAX_PAYLOAD_BYTES {
        return Err(CanonicalError::TooLarge);
    }
    let text = std::str::from_utf8(raw).map_err(|_| CanonicalError::Invalid)?;
    GO_SYNTAX
        .validate(text)
        .map_err(|_| CanonicalError::Invalid)?;
    let value = Scanner::new(text)
        .parse_value()
        .ok_or(CanonicalError::Invalid)?;
    let mut canonical = String::with_capacity(raw.len());
    write_value(&mut canonical, &value);
    if canonical.len() > MAX_PAYLOAD_BYTES {
        return Err(CanonicalError::CanonicalTooLarge);
    }
    Ok(canonical)
}

type Member<'a, T> = (Cow<'a, str>, T);

enum Node<'a> {
    Null,
    Bool(bool),
    String(Cow<'a, str>),
    Number(String),
    Array(Vec<Self>),
    Object(Vec<Member<'a, Self>>),
}

struct Scanner<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Scanner<'a> {
    const fn new(text: &'a str) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.bytes.get(self.pos), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn parse_value(&mut self) -> Option<Node<'a>> {
        self.skip_ws();
        match *self.bytes.get(self.pos)? {
            b'n' => {
                self.pos += 4;
                Some(Node::Null)
            }
            b't' => {
                self.pos += 4;
                Some(Node::Bool(true))
            }
            b'f' => {
                self.pos += 5;
                Some(Node::Bool(false))
            }
            b'"' => self.parse_string().map(Node::String),
            b'[' => self.parse_array(),
            b'{' => self.parse_object(),
            _ => self.parse_number(),
        }
    }

    fn parse_string(&mut self) -> Option<Cow<'a, str>> {
        let quote_start = self.pos;
        self.pos += 1;
        let mut escaped = false;
        while let Some(&byte) = self.bytes.get(self.pos) {
            match byte {
                b'"' => {
                    let end = self.pos;
                    self.pos += 1;
                    return self.finish_string(quote_start, end, escaped);
                }
                b'\\' => {
                    escaped = true;
                    self.pos += 2;
                }
                _ => self.pos += 1,
            }
        }
        None
    }

    fn finish_string(&self, quote_start: usize, end: usize, escaped: bool) -> Option<Cow<'a, str>> {
        if !escaped {
            return Some(Cow::Borrowed(&self.text[quote_start + 1..end]));
        }
        GO_SYNTAX
            .from_str::<String>(&self.text[quote_start..=end])
            .ok()
            .map(Cow::Owned)
    }

    fn parse_number(&mut self) -> Option<Node<'a>> {
        let start = self.pos;
        while let Some(&byte) = self.bytes.get(self.pos) {
            if matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b',' | b']' | b'}') {
                break;
            }
            self.pos += 1;
        }
        canonical_number(&self.text[start..self.pos]).map(Node::Number)
    }

    fn parse_array(&mut self) -> Option<Node<'a>> {
        self.pos += 1;
        self.skip_ws();
        let mut items = Vec::new();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Some(Node::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.bytes.get(self.pos)? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    return Some(Node::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_object(&mut self) -> Option<Node<'a>> {
        self.pos += 1;
        self.skip_ws();
        let mut members = Vec::new();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Some(Node::Object(members));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return None;
            }
            self.pos += 1;
            let value = self.parse_value()?;
            members.push((key, value));
            self.skip_ws();
            match self.bytes.get(self.pos)? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Some(Node::Object(members));
                }
                _ => return None,
            }
        }
    }
}

fn write_value(out: &mut String, value: &Node<'_>) {
    match value {
        Node::Null => out.push_str("null"),
        Node::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Node::String(text) => write_string(out, text),
        Node::Number(number) => out.push_str(number),
        Node::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Node::Object(members) => write_object(out, members),
    }
}

fn write_object(out: &mut String, members: &[Member<'_, Node<'_>>]) {
    let mut sorted: Vec<&Member<'_, Node<'_>>> = members.iter().collect();
    sorted.sort_by(|left, right| left.0.encode_utf16().cmp(right.0.encode_utf16()));
    out.push('{');
    for (index, (name, value)) in sorted.into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_string(out, name);
        out.push(':');
        write_value(out, value);
    }
    out.push('}');
}

fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            control if u32::from(control) < 0x20 => {
                let byte = usize::try_from(u32::from(control)).unwrap_or_default();
                out.push_str("\\u00");
                out.push(char::from(HEX[byte >> 4]));
                out.push(char::from(HEX[byte & 0x0f]));
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

fn canonical_number(lexeme: &str) -> Option<String> {
    let unsigned = lexeme.strip_prefix('-').unwrap_or(lexeme);
    if !lexeme.contains(['.', 'e', 'E']) {
        if lexeme == "-0" {
            return Some("0".to_owned());
        }
        return (!exceeds_safe_integer(unsigned)).then(|| lexeme.to_owned());
    }
    let (mantissa, exponent) = unsigned
        .split_once(['e', 'E'])
        .map_or((unsigned, None), |(mantissa, exponent)| {
            (mantissa, Some(exponent))
        });
    let (integer, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let joined = [integer, fraction].concat();
    let digits = joined.trim_start_matches('0');
    if digits.is_empty() {
        return Some("0".to_owned());
    }
    let exponent = exponent.map_or(Some(0), |text| text.parse::<i32>().ok())?;
    let scale = i64::from(exponent) - i64::try_from(fraction.len()).ok()?;
    let scaled = scale_digits(digits, scale)?;
    if exceeds_safe_integer(&scaled) {
        return None;
    }
    Some(if lexeme.starts_with('-') {
        format!("-{scaled}")
    } else {
        scaled
    })
}

fn scale_digits(digits: &str, scale: i64) -> Option<String> {
    if scale < 0 {
        let fractional = usize::try_from(scale.unsigned_abs()).ok()?;
        let end = digits.len().checked_sub(fractional)?;
        if digits[end..].bytes().any(|digit| digit != b'0') {
            return None;
        }
        let integer = digits[..end].trim_start_matches('0');
        return Some(if integer.is_empty() { "0" } else { integer }.to_owned());
    }
    let zeros = usize::try_from(scale).ok()?;
    if digits.len().saturating_add(zeros) > MAX_SAFE_INTEGER.len() {
        return None;
    }
    Some(format!("{digits}{}", "0".repeat(zeros)))
}

fn exceeds_safe_integer(digits: &str) -> bool {
    digits.len() > MAX_SAFE_INTEGER.len()
        || (digits.len() == MAX_SAFE_INTEGER.len() && digits > MAX_SAFE_INTEGER)
}
