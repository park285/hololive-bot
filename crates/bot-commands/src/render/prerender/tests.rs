use super::*;

impl<Src: Sources> Prerenderer<Src> {
    pub(in super::super) const fn with_clock(mut self, clock: fn() -> OffsetDateTime) -> Self {
        self.clock = clock;
        self
    }

    pub(in super::super) fn requeue_after_retry_delay(&self) {
        self.requeue_due(Instant::now() + retry::RETRY_DELAY);
    }
}
