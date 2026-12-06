use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Settings {
    #[serde(rename = "alarmAdvanceMinutes")]
    pub alarm_advance_minutes: i64,
    #[serde(rename = "targetMinutes", skip_serializing_if = "Vec::is_empty")]
    pub target_minutes: Vec<i64>,
}

#[derive(Default, Deserialize)]
struct Stored {
    #[serde(rename = "alarmAdvanceMinutes")]
    alarm_advance_minutes: Option<i64>,
    #[serde(rename = "targetMinutes", default)]
    target_minutes: Option<Vec<i64>>,
}

pub fn read_settings(path: &Path) -> Result<Option<Settings>, Failure> {
    match std::fs::read(path) {
        Ok(bytes) => stored(&bytes).map(Some),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Failure::wrap("open settings file", error)),
    }
}

pub fn persisted_target_minutes(path: &Path, configured: &[i64]) -> Result<Targets, Failure> {
    let minutes = read_settings(path)?.map_or_else(
        || configured_targets(configured),
        |settings| settings.target_minutes,
    );
    minutes
        .into_iter()
        .map(|minute| {
            u16::try_from(minute)
                .map_err(|_| Failure::new(format!("target minute {minute} exceeds 65535")))
        })
        .collect::<Result<Vec<u16>, Failure>>()
        .map(Targets)
}

fn stored(bytes: &[u8]) -> Result<Settings, Failure> {
    let stored = strictjson::decode::<Option<Stored>>(bytes)
        .context("decode settings file")?
        .unwrap_or_default();
    let Some(advance) = stored.alarm_advance_minutes.filter(|minutes| *minutes > 0) else {
        return Err(Failure::new(
            "settings file has no positive alarmAdvanceMinutes",
        ));
    };
    let targets = normalized(&stored.target_minutes.unwrap_or_default());
    if targets.is_empty() {
        return Err(Failure::new(
            "settings file has no positive targetMinutes; the alarmAdvanceMinutes-only format is unsupported",
        ));
    }
    Ok(Settings {
        alarm_advance_minutes: advance,
        target_minutes: targets,
    })
}

pub fn configured_targets(configured: &[i64]) -> Vec<i64> {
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
