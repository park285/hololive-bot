use super::*;

impl<S, J, T> Worker<S, J, T>
where
    S: Store,
    J: Judge,
    T: ThumbnailDownloader,
{
    pub(in super::super) fn set_clock(
        &mut self,
        clock: impl Fn() -> SystemTime + Send + Sync + 'static,
    ) {
        self.clock = Box::new(clock);
    }

    pub(in super::super) const fn set_gap(&mut self, gap: Duration) {
        self.gap = gap;
    }
}
