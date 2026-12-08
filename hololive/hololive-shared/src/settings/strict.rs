use std::fmt;
use std::num::IntErrorKind;

use envutil::Env;
use thiserror::Error;

pub struct Strict<'a> {
    env: &'a Env,
    errors: Vec<EnvError>,
}

#[derive(Debug, Error)]
pub enum EnvError {
    #[error("{0}")]
    Invalid(envutil::Error),
    #[error("envutil: env {0} is not valid UTF-8")]
    NotUtf8(String),
    #[error("envutil: invalid int env {key} ({cause})")]
    Int { key: String, cause: &'static str },
    #[error("envutil: invalid int64 env {key} ({cause})")]
    Int64 { key: String, cause: &'static str },
    #[error("envutil: invalid bool env {key} ({cause})")]
    Bool { key: String, cause: &'static str },
    #[error("read int64 env: envutil: invalid int64 env {key} ({cause})")]
    Duration { key: String, cause: &'static str },
    #[error("parse environment variable {0} as duration: value is out of range")]
    DurationRange(String),
    #[error("envutil: unsupported env {key} value {value:?}")]
    Choice { key: String, value: String },
    #[error("{0} is not supported by the Rust runtime; unset it")]
    Unsupported(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Seconds,
    Millis,
}

impl Unit {
    const fn nanos(self) -> i64 {
        match self {
            Self::Seconds => 1_000_000_000,
            Self::Millis => 1_000_000,
        }
    }
}

pub fn int(env: &Env, key: &str, default: i64) -> Result<i64, EnvError> {
    parse_int64(env, key, default).map_err(|cause| EnvError::Int {
        key: key.to_owned(),
        cause,
    })
}

pub fn int64(env: &Env, key: &str, default: i64) -> Result<i64, EnvError> {
    parse_int64(env, key, default).map_err(|cause| EnvError::Int64 {
        key: key.to_owned(),
        cause,
    })
}

pub fn strict_duration_unit(
    env: &Env,
    key: &str,
    default: time::Duration,
    unit: Unit,
) -> Result<time::Duration, EnvError> {
    let fallback =
        i64::try_from(default.whole_nanoseconds() / i128::from(unit.nanos())).unwrap_or(i64::MAX);
    let value = parse_int64(env, key, fallback).map_err(|cause| EnvError::Duration {
        key: key.to_owned(),
        cause,
    })?;
    if value > i64::MAX / unit.nanos() || value < i64::MIN / unit.nanos() {
        return Err(EnvError::DurationRange(key.to_owned()));
    }
    Ok(time::Duration::nanoseconds(value * unit.nanos()))
}

fn parse_int64(env: &Env, key: &str, default: i64) -> Result<i64, &'static str> {
    match env.require(key) {
        Ok(value) => match value.parse::<i64>() {
            Ok(parsed) => Ok(parsed),
            Err(error)
                if matches!(
                    error.kind(),
                    IntErrorKind::PosOverflow | IntErrorKind::NegOverflow
                ) =>
            {
                Err("value out of range")
            }
            Err(_) => Err("invalid syntax"),
        },
        Err(envutil::Error::Missing { .. }) => Ok(default),
        Err(_) => Err("not valid UTF-8"),
    }
}

fn read_optional_string(env: &Env, key: &str, default: &str) -> Result<String, EnvError> {
    match env.require(key) {
        Ok(value) => Ok(value.to_owned()),
        Err(envutil::Error::Missing { .. }) => Ok(default.to_owned()),
        Err(error) => Err(EnvError::Invalid(error)),
    }
}

impl<'a> Strict<'a> {
    pub const fn new(env: &'a Env) -> Self {
        Self {
            env,
            errors: Vec::new(),
        }
    }

    pub fn string(&mut self, key: &str, default: &str) -> String {
        let value = read_optional_string(self.env, key, default);
        self.keep(value)
    }

    pub fn raw(&mut self, key: &str) -> String {
        let value = self.env.var_os(key).map_or_else(
            || Ok(String::new()),
            |value| {
                value
                    .to_os_string()
                    .into_string()
                    .map_err(|_| EnvError::NotUtf8(key.to_owned()))
            },
        );
        self.keep(value)
    }

    pub fn unsupported(&mut self, key: &str) {
        let value = read_optional_string(self.env, key, "").and_then(|text| {
            if text.trim().is_empty() {
                Ok(())
            } else {
                Err(EnvError::Unsupported(key.to_owned()))
            }
        });
        self.keep(value);
    }

    pub fn int(&mut self, key: &str, default: i64) -> i64 {
        let value = int(self.env, key, default);
        self.keep(value)
    }

    pub fn int64(&mut self, key: &str, default: i64) -> i64 {
        let value = int64(self.env, key, default);
        self.keep(value)
    }

    pub fn seconds(&mut self, key: &str, default: time::Duration) -> time::Duration {
        let value = strict_duration_unit(self.env, key, default, Unit::Seconds);
        self.keep(value)
    }

    pub fn millis(&mut self, key: &str, default: time::Duration) -> time::Duration {
        let value = strict_duration_unit(self.env, key, default, Unit::Millis);
        self.keep(value)
    }

    pub fn choice<T: Default>(
        &mut self,
        key: &str,
        default: &str,
        parse: impl FnOnce(&str) -> Option<T>,
    ) -> T {
        let value = read_optional_string(self.env, key, default).and_then(|text| {
            parse(&text).ok_or_else(|| EnvError::Choice {
                key: key.to_owned(),
                value: text,
            })
        });
        self.keep(value)
    }

    pub fn bool(&mut self, key: &str, default: bool) -> bool {
        let value = self
            .env
            .bool(key)
            .map(|value| value.unwrap_or(default))
            .map_err(|error| match error {
                envutil::Error::Parse { key, .. } => EnvError::Bool {
                    key,
                    cause: "invalid syntax",
                },
                other => EnvError::Invalid(other),
            });
        self.keep(value)
    }

    pub fn finish(self, context: &'static str) -> Result<(), LoadError> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(LoadError {
                context,
                errors: EnvErrors(self.errors),
            })
        }
    }

    fn keep<T: Default>(&mut self, value: Result<T, EnvError>) -> T {
        value.unwrap_or_else(|error| {
            self.errors.push(error);
            T::default()
        })
    }
}

#[derive(Debug)]
pub struct EnvErrors(Vec<EnvError>);

impl EnvErrors {
    pub fn iter(&self) -> impl Iterator<Item = &EnvError> {
        self.0.iter()
    }
}

impl fmt::Display for EnvErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, error) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str("\n")?;
            }
            error.fmt(f)?;
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
#[error("{context}: {errors}")]
pub struct LoadError {
    pub context: &'static str,
    pub errors: EnvErrors,
}
