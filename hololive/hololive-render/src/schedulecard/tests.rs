use std::sync::OnceLock;

use super::Renderer;

mod alignment;
mod api;
mod cases;
mod golden;
mod week;

fn renderer() -> &'static Renderer {
    static RENDERER: OnceLock<Renderer> = OnceLock::new();
    RENDERER.get_or_init(|| Renderer::new().expect("embedded fonts parse"))
}
