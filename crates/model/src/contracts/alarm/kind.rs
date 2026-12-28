use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[strum(const_into_str, serialize_all = "SCREAMING_SNAKE_CASE")]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AlarmKind {
    Live,
    Community,
    Shorts,
    Birthday,
    Anniversary,
    EventGrade,
}

impl AlarmKind {
    pub const ALL: [Self; 6] = [
        Self::Live,
        Self::Community,
        Self::Shorts,
        Self::Birthday,
        Self::Anniversary,
        Self::EventGrade,
    ];
    pub const SUBSCRIBABLE: [Self; 3] = [Self::Live, Self::Community, Self::Shorts];

    pub const fn subscribable(self) -> bool {
        matches!(self, Self::Live | Self::Community | Self::Shorts)
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, strum::IntoStaticStr,
)]
#[strum(const_into_str, serialize_all = "snake_case")]
#[serde(rename_all = "lowercase")]
pub enum CelebrationKind {
    #[default]
    Birthday,
    Anniversary,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("unknown celebration kind {0:?}")]
pub struct ParseCelebrationKindError(pub String);

impl FromStr for CelebrationKind {
    type Err = ParseCelebrationKindError;

    fn from_str(label: &str) -> Result<Self, Self::Err> {
        [Self::Birthday, Self::Anniversary]
            .into_iter()
            .find(|kind| kind.into_str() == label)
            .ok_or_else(|| ParseCelebrationKindError(label.to_owned()))
    }
}

impl CelebrationKind {
    pub const fn alarm(self) -> AlarmKind {
        match self {
            Self::Birthday => AlarmKind::Birthday,
            Self::Anniversary => AlarmKind::Anniversary,
        }
    }
}
