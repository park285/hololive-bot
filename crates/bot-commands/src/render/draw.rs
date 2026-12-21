mod executor;

use std::hash::Hash;
use std::sync::{Arc, OnceLock};

use cache::flight::{FlightContext, FlightError, FlightOptions, FlightOutcome, SingleFlight};
use hololive_shared::panicguard;
use tokio::sync::watch;

pub use executor::RenderExecutor;

#[cfg(test)]
pub(super) mod tests;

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

type Signal = OnceLock<watch::Sender<Priority>>;

#[derive(Clone)]
pub(super) enum Demand {
    Local(Arc<watch::Sender<Priority>>),
    Shared(Arc<FlightContext<Signal>>),
}

impl Demand {
    pub(super) fn new(priority: Priority) -> Self {
        Self::Local(Arc::new(watch::Sender::new(priority)))
    }

    fn signal(&self) -> &watch::Sender<Priority> {
        match self {
            Self::Local(signal) => signal,
            Self::Shared(context) => context
                .data()
                .get_or_init(|| watch::Sender::new(Priority::Prewarm)),
        }
    }

    fn abandoned(&self) -> bool {
        matches!(self, Self::Shared(context) if context.is_abandoned())
    }

    pub(super) fn current(&self) -> Priority {
        *self.signal().borrow()
    }

    fn promote(&self, priority: Priority) {
        self.signal().send_if_modified(|current| {
            let raise = priority > *current;
            *current = (*current).max(priority);
            raise
        });
    }

    pub(super) async fn follow<T>(&self, parent: &Self, work: impl Future<Output = T>) -> T {
        if self.current() == Priority::Request {
            return work.await;
        }
        let mut changes = parent.signal().subscribe();
        tokio::pin!(work);
        loop {
            self.promote(*changes.borrow_and_update());
            if self.current() == Priority::Request {
                return work.await;
            }
            tokio::select! {
                result = &mut work => return result,
                _ = changes.changed() => {}
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct RenderFlights<K, T> {
    calls: SingleFlight<K, T, Signal>,
    options: FlightOptions,
}

type ResultOf<T> = Result<FlightOutcome<T>, FlightError>;

impl<K, T> RenderFlights<K, T>
where
    K: Clone + Eq + Hash + Send + Sync + 'static,
    T: Clone + Send + Sync + 'static,
{
    pub(super) fn new(options: FlightOptions) -> Self {
        Self {
            calls: SingleFlight::new(),
            options,
        }
    }

    pub(super) fn start<F, Fut>(
        &self,
        key: K,
        priority: Priority,
        work: F,
    ) -> (Demand, impl Future<Output = ResultOf<T>> + Send + 'static)
    where
        F: FnOnce(Demand) -> Fut,
        Fut: Future<Output = T> + Send + 'static,
    {
        let shared = move |context| {
            let demand = Demand::Shared(context);
            demand.promote(priority);
            demand
        };
        let (context, wait) = self
            .calls
            .start_with(key, self.options, move |context| work(shared(context)));
        (shared(context), wait)
    }
}

pub(super) struct Drawing<D: ?Sized> {
    draw: Arc<D>,
    pub(super) executor: RenderExecutor,
}

impl<D: ?Sized + Send + Sync + 'static> Drawing<D> {
    pub(super) const fn new(draw: Arc<D>, executor: RenderExecutor) -> Self {
        Self { draw, executor }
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
