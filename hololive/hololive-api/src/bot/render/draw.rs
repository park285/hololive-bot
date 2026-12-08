use std::sync::Arc;

use hololive_render::{calendar, schedulecard};
use hololive_shared::panicguard;
use tokio::sync::Semaphore;

pub trait CalendarDraw: Send + Sync + 'static {
    fn draw(&self, page: &calendar::Page) -> Result<Vec<u8>, calendar::RenderError>;
}

impl CalendarDraw for calendar::Renderer {
    fn draw(&self, page: &calendar::Page) -> Result<Vec<u8>, calendar::RenderError> {
        self.render(page)
    }
}

pub trait ScheduleDraw: Send + Sync + 'static {
    fn draw(
        &self,
        card: &schedulecard::Card,
        format: schedulecard::Format,
        template: schedulecard::Template,
    ) -> Result<Vec<Vec<u8>>, schedulecard::RenderError>;
}

impl ScheduleDraw for schedulecard::Renderer {
    fn draw(
        &self,
        card: &schedulecard::Card,
        format: schedulecard::Format,
        template: schedulecard::Template,
    ) -> Result<Vec<Vec<u8>>, schedulecard::RenderError> {
        self.render_pages(card, format, template)
    }
}

pub(super) struct Serialized {
    permits: Arc<Semaphore>,
}

impl Serialized {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(limit)),
        }
    }

    pub(super) async fn run<T: Send + 'static>(
        &self,
        name: &str,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, panicguard::Offloaded> {
        let permit = Arc::clone(&self.permits)
            .acquire_owned()
            .await
            .map_err(|_| panicguard::Offloaded::Cancelled)?;
        panicguard::offload(name, move || {
            let out = work();
            drop(permit);
            out
        })
        .await
    }
}
