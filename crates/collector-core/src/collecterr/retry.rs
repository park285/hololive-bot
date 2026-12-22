use std::time::Duration;

use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryHintKind {
    Default,
    After(Duration),
    At(Timestamp),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryHint(RetryHintKind);

impl RetryHint {
    pub const DEFAULT: Self = Self(RetryHintKind::Default);

    pub fn after(delay: Duration) -> Option<Self> {
        (!delay.is_zero() && delay.subsec_nanos().is_multiple_of(1_000_000))
            .then_some(Self(RetryHintKind::After(delay)))
    }

    pub fn at(at: Timestamp) -> Option<Self> {
        (!at.is_zero()).then_some(Self(RetryHintKind::At(at.utc())))
    }

    pub const fn kind(self) -> RetryHintKind {
        self.0
    }

    pub fn parse_retry_after(value: &str) -> Self {
        let value = value.trim();
        if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
            return value
                .parse::<u64>()
                .ok()
                .filter(|seconds| *seconds <= u64::from(i32::MAX.unsigned_abs()))
                .and_then(|seconds| Self::after(Duration::from_secs(seconds)))
                .unwrap_or(Self::DEFAULT);
        }
        parse_http_date(value)
            .and_then(Self::at)
            .unwrap_or(Self::DEFAULT)
    }
}

fn parse_http_date(text: &str) -> Option<Timestamp> {
    let at = httpdate::parse_http_date(text).ok()?;
    Timestamp::new(OffsetDateTime::from(at))
}
