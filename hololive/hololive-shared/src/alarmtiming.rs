use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;

use serde::Deserialize;

use crate::failure::{Context, Failure};
use crate::strictjson;

#[cfg(test)]
mod tests;

const DEFAULT_TARGET_MINUTES: [i64; 3] = [5, 3, 1];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Targets(Vec<u16>);

impl Targets {
    pub fn from_advance(minutes: u16) -> Option<Self> {
        Some(Self(match minutes {
            1 => vec![1],
            2 => vec![2, 1],
            3 => vec![3, 1],
            4..=1440 => vec![minutes, 3, 1],
            _ => return None,
        }))
    }

    pub fn as_slice(&self) -> &[u16] {
        &self.0
    }
}

impl Default for Targets {
    fn default() -> Self {
        Self(vec![5, 3, 1])
    }
}

#[derive(Deserialize)]
struct Stored {
    #[serde(rename = "alarmAdvanceMinutes")]
    alarm_advance_minutes: Option<i64>,
    #[serde(rename = "targetMinutes", default)]
    target_minutes: Option<Vec<i64>>,
}

pub fn persisted_target_minutes(path: &Path, configured: &[i64]) -> Result<Targets, Failure> {
    let minutes = match std::fs::read(path) {
        Ok(bytes) => stored(&bytes)?,
        Err(error) if error.kind() == ErrorKind::NotFound => from_configured(configured),
        Err(error) => return Err(Failure::wrap("open settings file", error)),
    };
    minutes
        .into_iter()
        .map(|minute| {
            u16::try_from(minute)
                .map_err(|_| Failure::new(format!("target minute {minute} exceeds 65535")))
        })
        .collect::<Result<Vec<u16>, Failure>>()
        .map(Targets)
}

fn stored(bytes: &[u8]) -> Result<Vec<i64>, Failure> {
    let stored: Stored = strictjson::decode(bytes).context("decode settings file")?;
    if stored
        .alarm_advance_minutes
        .is_none_or(|minutes| minutes <= 0)
    {
        return Err(Failure::new(
            "settings file has no positive alarmAdvanceMinutes",
        ));
    }
    let targets = normalized(&stored.target_minutes.unwrap_or_default());
    if targets.is_empty() {
        return Err(Failure::new(
            "settings file has no positive targetMinutes; the alarmAdvanceMinutes-only format is unsupported",
        ));
    }
    Ok(targets)
}

fn from_configured(configured: &[i64]) -> Vec<i64> {
    match normalized(configured).as_slice() {
        [] => DEFAULT_TARGET_MINUTES.to_vec(),
        [minute] => match *minute {
            ..=1 => vec![1],
            2 => vec![2, 1],
            3 => vec![3, 1],
            minute => vec![minute, 3, 1],
        },
        minutes => minutes.to_vec(),
    }
}

fn normalized(minutes: &[i64]) -> Vec<i64> {
    let unique: BTreeSet<i64> = minutes
        .iter()
        .copied()
        .filter(|minute| *minute > 0)
        .collect();
    unique.into_iter().rev().collect()
}
