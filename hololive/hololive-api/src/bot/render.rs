mod cache;
pub mod calendar;
mod draw;
mod generation;
pub mod metrics;
mod photos;
mod prerender;
mod record;
pub mod schedule;
mod shared;
mod variant;

#[cfg(test)]
mod tests;

use std::fmt;

pub use cache::{Album, CacheStats};
pub use calendar::{Calendar, CalendarConfig, CalendarError};
pub use draw::{CalendarDraw, ScheduleDraw};
pub use metrics::Metrics;
pub use photos::Photos;
pub use prerender::{Prerenderer, Sources};
pub use schedule::{Schedule, ScheduleConfig, ScheduleError, ScheduleRequest};

#[derive(Debug)]
pub struct PrewarmError<E> {
    pub warmed: usize,
    pub source: E,
}

impl<E> fmt::Display for PrewarmError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "prewarm stopped after {} images", self.warmed)
    }
}

impl<E: std::error::Error + 'static> std::error::Error for PrewarmError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}
