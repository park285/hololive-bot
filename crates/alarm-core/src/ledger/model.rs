use serde::Serialize;

use crate::keys;

pub(super) const MAX_PER_SEND_UNIT: i32 = 10;

pub(super) const MAX_GENERATION: i32 = 2;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, strum::EnumString, strum::Display, strum::IntoStaticStr,
)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum Status {
    Pending,
    Leased,
    Retry,
    Sending,
    Sent,
    Dlq,
    Quarantined,
    Cancelled,
}

impl Status {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Dlq | Self::Quarantined | Self::Cancelled)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct Claim {
    pub id: i64,
    #[serde(rename = "attempt_count")]
    pub attempt: i32,
}

pub fn releasable(claim_keys: &[String]) -> Vec<String> {
    claim_keys
        .iter()
        .map(|key| key.trim())
        .filter(|key| {
            [
                keys::CLAIM,
                keys::ROOM_TRANSITION,
                keys::SCHEDULE_TRANSITION,
            ]
            .iter()
            .any(|prefix| key.starts_with(prefix))
        })
        .map(str::to_owned)
        .collect()
}
