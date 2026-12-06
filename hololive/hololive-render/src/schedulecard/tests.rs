use std::sync::OnceLock;

use super::{Renderer, Template};

#[test]
fn templates_round_trip_through_their_stored_names() {
    for template in [Template::Classic, Template::Orbit] {
        assert_eq!(template.as_str().parse::<Template>(), Ok(template));
    }
    assert!("Classic".parse::<Template>().is_err());
    assert!("".parse::<Template>().is_err());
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
