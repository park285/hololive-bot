#[cfg(test)]
mod tests;

use std::error::Error;
use std::fmt;

use jsonv::{Invalid, Member, Number, Object, Value};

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
    let value = jsonv::parse_numbers(text, |number| {
        canonical_number(number.as_str())
            .map(|canonical| Value::Number(Number::new(canonical)))
            .ok_or(Invalid)
    })
    .map_err(|Invalid| CanonicalError::Invalid)?;
    let mut canonical = String::with_capacity(raw.len());
    write_value(&mut canonical, &value);
    if canonical.len() > MAX_PAYLOAD_BYTES {
        return Err(CanonicalError::CanonicalTooLarge);
    }
    Ok(canonical)
}

fn write_value(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::String(text) => write_string(out, text),
        Value::Number(number) => out.push_str(number.as_str()),
        Value::Int(number) => out.push_str(&number.to_string()),
        Value::Uint(number) => out.push_str(&number.to_string()),
        Value::Float(number) => out.push_str(&jsonv::format_float(*number).unwrap_or_default()),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Object(object) => write_object(out, object),
    }
}

fn write_object(out: &mut String, object: &Object) {
    let mut members: Vec<&Member> = object.members().iter().collect();
    members.sort_by(|left, right| left.name.encode_utf16().cmp(right.name.encode_utf16()));
    out.push('{');
    for (index, member) in members.into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_string(out, &member.name);
        out.push(':');
        write_value(out, &member.value);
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
