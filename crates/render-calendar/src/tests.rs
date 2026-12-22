use std::sync::OnceLock;

use super::Renderer;

mod api;
mod cases;
mod golden;
mod labels;

fn renderer() -> &'static Renderer {
    static RENDERER: OnceLock<Renderer> = OnceLock::new();
    RENDERER.get_or_init(|| Renderer::new().expect("embedded fonts parse"))
}
