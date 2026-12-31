use super::*;

impl Clock {
    pub(super) fn paused(at: OffsetDateTime) -> Self {
        Self(Some((at, tokio::time::Instant::now())))
    }
}
