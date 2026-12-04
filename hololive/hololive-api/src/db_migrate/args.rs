use std::fmt;
use std::slice;
use std::time::Duration;

use crate::migration_runner::{MAX_STATEMENT_TIMEOUT, Mode};

const DEPLOYMENT_ARGS: [&str; 3] = ["--schema-only", "--initialize", "--check"];
const NANOS_PER_UNIT: [(&str, u128); 8] = [
    ("ns", 1),
    ("us", 1_000),
    ("\u{b5}s", 1_000),
    ("\u{3bc}s", 1_000),
    ("ms", 1_000_000),
    ("s", 1_000_000_000),
    ("m", 60_000_000_000),
    ("h", 3_600_000_000_000),
];
const MAX_GO_DURATION_NANOS: u128 = i64::MAX as u128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invocation {
    pub mode: Mode,
    pub statement_timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgsError {
    Help,
    BadSyntax(String),
    DeploymentOnly,
    UnknownFlag(String),
    MissingValue(String),
    BadValue { flag: String, value: String },
    Positional,
    MultipleModes,
    StatementTimeout,
}

impl fmt::Display for ArgsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Help => f.write_str("flag: help requested"),
            Self::BadSyntax(arg) => write!(f, "bad flag syntax: {arg}"),
            Self::DeploymentOnly => f.write_str("specify --schema-only, --check, or --initialize"),
            Self::UnknownFlag(flag) => write!(f, "flag provided but not defined: -{flag}"),
            Self::MissingValue(flag) => write!(f, "flag needs an argument: -{flag}"),
            Self::BadValue { flag, value } if flag == "statement-timeout" => {
                write!(f, "invalid value {value:?} for flag -{flag}: parse error")
            }
            Self::BadValue { flag, value } => {
                write!(
                    f,
                    "invalid boolean value {value:?} for -{flag}: parse error"
                )
            }
            Self::Positional => f.write_str("unexpected positional argument"),
            Self::MultipleModes => f.write_str("select a single migration or login-role operation"),
            Self::StatementTimeout => f.write_str("statement-timeout must be between 0 and 10m0s"),
        }
    }
}

impl std::error::Error for ArgsError {}

impl ArgsError {
    pub const fn is_usage(&self) -> bool {
        matches!(
            self,
            Self::Help
                | Self::BadSyntax(_)
                | Self::UnknownFlag(_)
                | Self::MissingValue(_)
                | Self::BadValue { .. }
        )
    }
}

pub fn parse(args: &[String], deployment_only: bool) -> Result<Invocation, ArgsError> {
    let deployable = matches!(args, [only] if DEPLOYMENT_ARGS.contains(&only.as_str()));
    if deployment_only && !deployable {
        return Err(ArgsError::DeploymentOnly);
    }
    let mut flags = Flags::default();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--" {
            return match rest.next() {
                Some(_) => Err(ArgsError::Positional),
                None => flags.invocation(),
            };
        }
        let Some(flag) = arg
            .strip_prefix("--")
            .or_else(|| arg.strip_prefix('-'))
            .filter(|_| arg.len() > 1)
        else {
            return Err(ArgsError::Positional);
        };
        if flag.is_empty() || flag.starts_with('-') || flag.starts_with('=') {
            return Err(ArgsError::BadSyntax(arg.clone()));
        }
        flags.set(flag, &mut rest)?;
    }
    flags.invocation()
}

#[derive(Default)]
struct Flags {
    modes: [bool; 4],
    statement_timeout: Option<Duration>,
    negative_timeout: bool,
}

const MODE_FLAGS: [(&str, Mode); 4] = [
    ("check", Mode::Check),
    ("configure-login-roles", Mode::ConfigureLoginRoles),
    ("initialize", Mode::Initialize),
    ("schema-only", Mode::SchemaOnly),
];

impl Flags {
    fn set(&mut self, flag: &str, rest: &mut slice::Iter<'_, String>) -> Result<(), ArgsError> {
        let (name, inline) = flag
            .split_once('=')
            .map_or((flag, None), |(name, value)| (name, Some(value)));
        let target = match name {
            "statement-timeout" => {
                let value = inline
                    .or_else(|| rest.next().map(String::as_str))
                    .ok_or_else(|| ArgsError::MissingValue(name.to_owned()))?;
                let (negative, timeout) =
                    parse_go_duration(value).ok_or_else(|| bad_value(name, value))?;
                self.negative_timeout = negative && !timeout.is_zero();
                self.statement_timeout = Some(timeout);
                return Ok(());
            }
            "h" | "help" => return Err(ArgsError::Help),
            other => MODE_FLAGS
                .iter()
                .position(|(flag, _)| *flag == other)
                .map(|index| &mut self.modes[index])
                .ok_or_else(|| ArgsError::UnknownFlag(other.to_owned()))?,
        };
        *target = match inline {
            None => true,
            Some(value) => parse_go_bool(value).ok_or_else(|| bad_value(name, value))?,
        };
        Ok(())
    }

    fn invocation(self) -> Result<Invocation, ArgsError> {
        let mut selected = MODE_FLAGS
            .iter()
            .zip(self.modes)
            .filter_map(|((_, mode), on)| on.then_some(*mode));
        let mode = selected.next().unwrap_or_default();
        if selected.next().is_some() {
            return Err(ArgsError::MultipleModes);
        }
        let statement_timeout = self.statement_timeout.unwrap_or_default();
        if self.negative_timeout || statement_timeout > MAX_STATEMENT_TIMEOUT {
            return Err(ArgsError::StatementTimeout);
        }
        Ok(Invocation {
            mode,
            statement_timeout,
        })
    }
}

fn bad_value(flag: &str, value: &str) -> ArgsError {
    ArgsError::BadValue {
        flag: flag.to_owned(),
        value: value.to_owned(),
    }
}

fn parse_go_bool(value: &str) -> Option<bool> {
    match value {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

pub(super) fn parse_go_duration(text: &str) -> Option<(bool, Duration)> {
    let (negative, mut rest) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    if rest == "0" {
        return Some((negative, Duration::ZERO));
    }
    if rest.is_empty() {
        return None;
    }
    let mut total: u128 = 0;
    while !rest.is_empty() {
        let number_end = rest
            .find(|character: char| !character.is_ascii_digit() && character != '.')
            .unwrap_or(rest.len());
        let (number, tail) = rest.split_at(number_end);
        let unit_end = tail
            .find(|character: char| character.is_ascii_digit() || character == '.')
            .unwrap_or(tail.len());
        let (unit, next) = tail.split_at(unit_end);
        total = total.checked_add(component_nanos(number, unit)?)?;
        rest = next;
    }
    let nanos = u64::try_from(total)
        .ok()
        .filter(|_| total <= MAX_GO_DURATION_NANOS)?;
    Some((negative, Duration::from_nanos(nanos)))
}

fn component_nanos(number: &str, unit: &str) -> Option<u128> {
    let scale = NANOS_PER_UNIT
        .iter()
        .find_map(|(name, scale)| (*name == unit).then_some(*scale))?;
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if (whole.is_empty() && fraction.is_empty())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let whole_nanos = if whole.is_empty() {
        0
    } else {
        whole.parse::<u128>().ok()?.checked_mul(scale)?
    };
    let mut fraction_nanos: u128 = 0;
    let mut divisor: u128 = 1;
    for digit in fraction.bytes().take(18) {
        fraction_nanos = fraction_nanos * 10 + u128::from(digit - b'0');
        divisor *= 10;
    }
    whole_nanos.checked_add(fraction_nanos * scale / divisor)
}
