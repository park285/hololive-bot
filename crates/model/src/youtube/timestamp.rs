use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_shared::rfc3339;
use time::OffsetDateTime;

#[cfg(test)]
mod tests;

pub fn canonical(at: SystemTime) -> SystemTime {
    match at.duration_since(UNIX_EPOCH) {
        Ok(since) => UNIX_EPOCH + micros(since),
        Err(before) => {
            let before = before.duration();
            let floored = micros(before);
            if floored < before {
                UNIX_EPOCH - floored - Duration::from_micros(1)
            } else {
                UNIX_EPOCH - floored
            }
        }
    }
}

const fn micros(span: Duration) -> Duration {
    Duration::new(span.as_secs(), span.subsec_micros() * 1000)
}

pub fn format(at: SystemTime) -> String {
    rfc3339::format(OffsetDateTime::from(at))
}
