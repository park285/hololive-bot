mod executor;

use hololive_shared::panicguard;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use tokio::sync::watch;

pub use executor::RenderExecutor;

#[cfg(test)]
mod tests;

pub trait CalendarDraw: Send + Sync + 'static {
    fn draw(
        &self,
        page: &hololive_render_calendar::Page,
    ) -> Result<Vec<u8>, hololive_render_calendar::RenderError>;
}

impl CalendarDraw for hololive_render_calendar::Renderer {
    fn draw(
        &self,
        page: &hololive_render_calendar::Page,
    ) -> Result<Vec<u8>, hololive_render_calendar::RenderError> {
        self.render(page)
    }
}

pub trait ScheduleDraw: Send + Sync + 'static {
    fn draw(
        &self,
        card: &hololive_render_schedule::Card,
    ) -> Result<Vec<u8>, hololive_render_schedule::RenderError>;
}

impl ScheduleDraw for hololive_render_schedule::Renderer {
    fn draw(
        &self,
        card: &hololive_render_schedule::Card,
    ) -> Result<Vec<u8>, hololive_render_schedule::RenderError> {
        self.render(card)
    }
}

#[derive(Clone, Copy, Debug, PartialOrd, Ord, PartialEq, Eq)]
pub(super) enum Priority {
    Prewarm,
    Notice,
    Request,
}

#[derive(Clone)]
pub(super) struct Demand(Arc<watch::Sender<Priority>>);

impl Demand {
    pub(super) fn new(priority: Priority) -> Self {
        Self(Arc::new(watch::Sender::new(priority)))
    }

    pub(super) fn current(&self) -> Priority {
        *self.0.borrow()
    }
}

type FlightSignal = Weak<watch::Sender<Priority>>;

pub(super) struct Drawing<D: ?Sized, K> {
    draw: Arc<D>,
    pub(super) executor: RenderExecutor,
    flights: Mutex<HashMap<K, FlightSignal>>,
}

impl<D: ?Sized + Send + Sync + 'static, K: Clone + Eq + Hash> Drawing<D, K> {
    pub(super) fn new(draw: Arc<D>, executor: RenderExecutor) -> Self {
        Self {
            draw,
            executor,
            flights: Mutex::default(),
        }
    }

    pub(super) fn demand(&self, key: &K, priority: Priority) -> Demand {
        let mut flights = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = flights.get(key).and_then(Weak::upgrade) {
            existing.send_if_modified(|current| {
                let raise = priority > *current;
                *current = (*current).max(priority);
                raise
            });
            return Demand(existing);
        }
        flights.retain(|_, item| item.strong_count() != 0);
        let demand = Demand::new(priority);
        flights.insert(key.clone(), Arc::downgrade(&demand.0));
        demand
    }

    pub(super) async fn run<T: Send + 'static>(
        &self,
        name: &'static str,
        demand: &Demand,
        work: impl FnOnce(&D) -> T + Send + 'static,
    ) -> Result<T, panicguard::Offloaded> {
        let draw = Arc::clone(&self.draw);
        self.executor.run(name, demand, move || work(&draw)).await
    }
}
