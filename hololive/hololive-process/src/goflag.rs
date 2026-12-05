#[cfg(test)]
mod tests;

use std::fmt;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagError {
    Help,
    BadSyntax(String),
    UnknownFlag(String),
    MissingValue(String),
}

impl fmt::Display for FlagError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Help => f.write_str("flag: help requested"),
            Self::BadSyntax(arg) => write!(f, "bad flag syntax: {arg}"),
            Self::UnknownFlag(flag) => write!(f, "flag provided but not defined: -{flag}"),
            Self::MissingValue(flag) => write!(f, "flag needs an argument: -{flag}"),
        }
    }
}

impl std::error::Error for FlagError {}

enum Token<'a> {
    Terminator,
    Positional,
    Flag(&'a str, Option<&'a str>),
}

pub fn parse<'a, E: From<FlagError>>(
    specs: &[(&'static str, Kind)],
    args: &'a [String],
    mut set: impl FnMut(&'static str, Option<&'a str>) -> Result<(), E>,
) -> Result<&'a [String], E> {
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        index += 1;
        let (name, inline) = match token(arg)? {
            Token::Terminator => return Ok(&args[index..]),
            Token::Positional => return Ok(&args[index - 1..]),
            Token::Flag(name, inline) => (name, inline),
        };
        let (known, kind) = lookup(specs, name)?;
        let value = match (kind, inline) {
            (Kind::Bool, inline) | (Kind::Value, inline @ Some(_)) => inline,
            (Kind::Value, None) => {
                let next = args
                    .get(index)
                    .ok_or_else(|| FlagError::MissingValue(name.to_owned()))?;
                index += 1;
                Some(next.as_str())
            }
        };
        set(known, value)?;
    }
    Ok(&args[args.len()..])
}

fn token(arg: &str) -> Result<Token<'_>, FlagError> {
    if arg == "--" {
        return Ok(Token::Terminator);
    }
    let Some(flag) = arg
        .strip_prefix("--")
        .or_else(|| arg.strip_prefix('-'))
        .filter(|_| arg.len() > 1)
    else {
        return Ok(Token::Positional);
    };
    if flag.is_empty() || flag.starts_with('-') || flag.starts_with('=') {
        return Err(FlagError::BadSyntax(arg.to_owned()));
    }
    Ok(flag
        .split_once('=')
        .map_or(Token::Flag(flag, None), |(name, value)| {
            Token::Flag(name, Some(value))
        }))
}

fn lookup(specs: &[(&'static str, Kind)], name: &str) -> Result<(&'static str, Kind), FlagError> {
    specs
        .iter()
        .find(|(spec, _)| *spec == name)
        .copied()
        .ok_or_else(|| {
            if matches!(name, "h" | "help") {
                FlagError::Help
            } else {
                FlagError::UnknownFlag(name.to_owned())
            }
        })
}

pub fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

pub fn parse_int(text: &str) -> Option<i64> {
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    if !underscores_ok(digits) {
        return None;
    }
    let digits = digits.replace('_', "");
    let (radix, body) = radix(&digits);
    if body.is_empty() || body.starts_with(['+', '-']) {
        return None;
    }
    let magnitude = i128::from(u64::from_str_radix(body, radix).ok()?);
    i64::try_from(if negative { -magnitude } else { magnitude }).ok()
}

fn underscores_ok(digits: &str) -> bool {
    let (start, hex, body) = base_prefix(digits.as_bytes());
    body.iter()
        .try_fold(start, |saw, &byte| underscore_step(saw, byte, hex))
        .is_some_and(|saw| saw != b'_')
}

const fn base_prefix(bytes: &[u8]) -> (u8, bool, &[u8]) {
    match bytes {
        [b'0', prefix, rest @ ..] if matches!(prefix.to_ascii_lowercase(), b'b' | b'o' | b'x') => {
            (b'0', prefix.eq_ignore_ascii_case(&b'x'), rest)
        }
        _ => (b'^', false, bytes),
    }
}

const fn underscore_step(saw: u8, byte: u8, hex: bool) -> Option<u8> {
    match byte {
        b'_' if saw != b'0' => None,
        b'_' => Some(b'_'),
        _ if byte.is_ascii_digit() || (hex && byte.is_ascii_hexdigit()) => Some(b'0'),
        _ if saw == b'_' => None,
        _ => Some(b'!'),
    }
}

fn radix(digits: &str) -> (u32, &str) {
    let lower = digits.get(..2).map(str::to_ascii_lowercase);
    match lower.as_deref() {
        Some("0x") => (16, &digits[2..]),
        Some("0b") => (2, &digits[2..]),
        Some("0o") => (8, &digits[2..]),
        _ if digits.len() > 1 && digits.starts_with('0') => (8, &digits[1..]),
        _ => (10, digits),
    }
}

pub fn parse_duration(text: &str) -> Option<(bool, Duration)> {
    let nanos = gotext::duration::parse(text)?;
    Some((nanos < 0, Duration::from_nanos(nanos.unsigned_abs())))
}
