use super::*;

impl<F, C> CachedCelebrationFinder<F, C>
where
    F: CelebrationFinder + 'static,
    C: CalendarCacheStore + 'static,
{
    #[must_use]
    pub const fn with_load_timeout(mut self, timeout: Duration) -> Self {
        self.load_timeout = timeout;
        self
    }
}
