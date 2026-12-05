use std::time::{Duration, SystemTime};

const MAX_RETRY_AFTER: Duration = Duration::from_mins(5);

pub(super) fn parse(header: &str, now: SystemTime) -> Option<SystemTime> {
    let value = header.trim();
    if value.is_empty() {
        return None;
    }
    let limit = now + MAX_RETRY_AFTER;
    if value.bytes().all(|byte| byte.is_ascii_digit()) {
        let seconds = value
            .parse::<u64>()
            .ok()
            .filter(|seconds| i64::try_from(*seconds).is_ok());
        if let Some(seconds) = seconds {
            return Some(if seconds > MAX_RETRY_AFTER.as_secs() {
                limit
            } else {
                now + Duration::from_secs(seconds)
            });
        }
    }
    httpdate::parse_http_date(value)
        .ok()
        .map(|until| until.min(limit))
}
