use std::time::Duration;

use envutil::{DotenvOptions, Env};

use super::strict::{EnvError, Unit, strict_duration_unit};
use crate::failure::{Context, Failure};

pub fn dot_env() -> Result<Env, Failure> {
    Env::load(DotenvOptions::default()).context("load .env")
}

pub fn comma_separated(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn required_positive_int(env: &Env, key: &str, fallback: i64) -> Result<i64, Failure> {
    let Some(raw) = env.var_os(key) else {
        return Ok(fallback);
    };
    if raw.to_str().is_some_and(|raw| raw.trim().is_empty()) {
        return Err(Failure::new(format!("{key} must be a positive integer")));
    }
    let value = env
        .int(key)
        .map_err(EnvError::Invalid)
        .context("read int env")?
        .unwrap_or(fallback);
    if value <= 0 {
        return Err(Failure::new(format!("{key} must be positive")));
    }
    Ok(value)
}

pub fn required_seconds(env: &Env, key: &str, fallback: Duration) -> Result<Duration, Failure> {
    required_duration(env, key, fallback, Unit::Seconds)
}

pub fn required_millis(env: &Env, key: &str, fallback: Duration) -> Result<Duration, Failure> {
    required_duration(env, key, fallback, Unit::Millis)
}

fn required_duration(
    env: &Env,
    key: &str,
    fallback: Duration,
    unit: Unit,
) -> Result<Duration, Failure> {
    let Some(raw) = env.var_os(key) else {
        return Ok(fallback);
    };
    if raw.to_str().is_some_and(|raw| raw.trim().is_empty()) {
        return Err(Failure::new(format!("{key} must be a positive duration")));
    }
    let default = time::Duration::try_from(fallback).unwrap_or(time::Duration::MAX);
    let value = strict_duration_unit(env, key, default, unit)
        .map_err(|error| Failure::new(error.to_string()))?;
    Duration::try_from(value)
        .ok()
        .filter(|value| !value.is_zero())
        .ok_or_else(|| Failure::new(format!("{key} must be positive")))
}
