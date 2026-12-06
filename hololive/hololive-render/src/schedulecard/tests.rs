use std::sync::OnceLock;

use super::{Renderer, Template};

#[test]
fn templates_round_trip_through_their_stored_names() {
    for template in [Template::Classic, Template::Orbit] {
        assert_eq!(Template::parse(template.as_str()), Some(template));
    }
    assert_eq!(Template::parse("Classic"), None);
    assert_eq!(Template::parse(""), None);
}

mod api;
mod cases;
mod golden;
mod orbit;
mod week;

fn renderer() -> &'static Renderer {
    static RENDERER: OnceLock<Renderer> = OnceLock::new();
    RENDERER.get_or_init(|| Renderer::new().expect("embedded fonts parse"))
}
