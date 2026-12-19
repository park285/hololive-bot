use std::time::{Duration, SystemTime};

#[cfg(test)]
mod tests;

pub const LATENCY_EXCEEDED_MILLIS: i64 = 120_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    pub actual_published_at: Option<SystemTime>,
    pub alarm_sent_at: Option<SystemTime>,
    pub latency_millis: Option<i64>,
    pub latency_exceeded: Option<bool>,
}

fn latency(published: SystemTime, sent: SystemTime) -> i64 {
    let millis = |span: Duration| i64::try_from(span.as_millis()).unwrap_or(i64::MAX);
    match sent.duration_since(published) {
        Ok(ahead) => millis(ahead),
        Err(behind) => -millis(behind.duration()),
    }
}

pub fn timing(published: Option<SystemTime>, sent: Option<SystemTime>) -> Timing {
    let latency_millis = published
        .zip(sent)
        .map(|(published, sent)| latency(published, sent));
    Timing {
        actual_published_at: published,
        alarm_sent_at: sent,
        latency_millis,
        latency_exceeded: latency_millis.map(|millis| millis > LATENCY_EXCEEDED_MILLIS),
    }
}
