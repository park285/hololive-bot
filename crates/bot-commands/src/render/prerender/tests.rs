use super::*;

impl<Src: Sources> Prerenderer<Src> {
    pub(in super::super) const fn with_clock(mut self, clock: fn() -> OffsetDateTime) -> Self {
        self.clock = clock;
        self
    }
}
