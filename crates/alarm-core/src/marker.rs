use std::time::Duration;

use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;
use time::OffsetDateTime;

#[cfg(test)]
mod tests;

pub const LIVE_CATCHUP_SUPPRESS_WINDOW: Duration = Duration::from_mins(15);

#[derive(Default, Deserialize)]
#[serde(default)]
struct Marker {
    notified_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkerVerdict {
    Suppressed,
    Stale,
    InvalidTime(String),
}

pub fn marker_verdict(
    marker: &[u8],
    now: OffsetDateTime,
) -> Result<MarkerVerdict, serde_json::Error> {
    let notified = serde_json::from_slice::<Option<Marker>>(marker)?
        .and_then(|marker| marker.notified_at)
        .unwrap_or_default();
    if notified.is_empty() {
        return Ok(MarkerVerdict::Stale);
    }
    Ok(match notified.parse::<Timestamp>() {
        Err(_) => MarkerVerdict::InvalidTime(notified),
        Ok(at) if now - at.get() <= LIVE_CATCHUP_SUPPRESS_WINDOW => MarkerVerdict::Suppressed,
        Ok(_) => MarkerVerdict::Stale,
    })
}
