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

pub use cache::CacheStats;
pub use calendar::{Calendar, CalendarConfig, CalendarError};
pub(super) use draw::RenderExecutor;
pub use draw::{CalendarDraw, ScheduleDraw};
pub use metrics::Metrics;
pub use photos::Photos;
pub use prerender::{Prerenderer, Sources};
pub use schedule::{
    CollectedScheduleRequest, Schedule, ScheduleConfig, ScheduleError, ScheduleRequest,
};

#[derive(Debug, thiserror::Error)]
#[error("prewarm stopped after {warmed} images")]
pub struct PrewarmError<E> {
    pub warmed: usize,
    pub source: E,
}
