use std::sync::OnceLock;

use super::{Canvas, Card, Fallback, Fonts, RenderError, Renderer};

mod alignment;
mod api;
mod cases;
mod golden;
mod week;

fn renderer() -> &'static Renderer {
    static RENDERER: OnceLock<Renderer> = OnceLock::new();
    RENDERER.get_or_init(|| Renderer::new().expect("embedded fonts parse"))
}

impl Renderer {
    pub(super) fn drawn_text(
        &self,
        card: &Card,
    ) -> Result<Vec<hololive_render::draw::canvas::DrawnText>, RenderError> {
        let fonts = Fonts::new(&self.fonts, Fallback::ScheduleCard);
        Ok(self
            .paint_canvas(card, &fonts, Canvas::recording_card)?
            .drawn_text
            .unwrap_or_default())
    }
}
