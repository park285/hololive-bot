use time::OffsetDateTime;

#[derive(Clone, Copy, Debug)]
pub struct Clock(pub(super) Option<(OffsetDateTime, tokio::time::Instant)>);

impl Clock {
    pub const fn system() -> Self {
        Self(None)
    }

    pub(super) fn now(&self) -> OffsetDateTime {
        match self.0 {
            None => OffsetDateTime::now_utc(),
            Some((at, base)) => at + (tokio::time::Instant::now() - base),
        }
    }
}
