use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kakaotalk_bot::model::{CallbackToken, TokenError};
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Callback {
    pub token: String,
    pub received_at_ms: u64,
}

impl Callback {
    pub fn from_token(token: &CallbackToken) -> Self {
        let received_at_ms = token
            .received_at()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
            });
        Self {
            token: token.expose().to_owned(),
            received_at_ms,
        }
    }

    pub fn restore(&self) -> Result<CallbackToken, TokenError> {
        let received_at = UNIX_EPOCH
            .checked_add(Duration::from_millis(self.received_at_ms))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        CallbackToken::restore(self.token.clone(), received_at)
    }
}

impl fmt::Debug for Callback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Callback")
            .field("token", &"[REDACTED]")
            .field("received_at_ms", &self.received_at_ms)
            .finish()
    }
}
