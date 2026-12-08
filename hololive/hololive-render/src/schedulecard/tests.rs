use std::sync::OnceLock;

use super::{
    Canvas, Card, Fallback, Fonts, Format, Image, OrbitJob, RenderError, Renderer, SUPERSAMPLE,
    Template,
};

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

impl Renderer {
    fn paint_orbit(&self, card: &Card, format: Format) -> Result<Vec<Image>, RenderError> {
        let fonts = Fonts::new(&self.fonts, Fallback::ScheduleCard);
        let OrbitJob { view, pages, bg } = self.prepare_orbit(card, format, &fonts)?;
        let (w, h) = format.size();
        let total = pages.len();
        let mut c = Canvas::new(w, h, SUPERSAMPLE, &fonts);
        let assets = super::orbit::PageAssets::new(&c, bg, &view);
        let mut out = Vec::with_capacity(total);
        for (i, page) in pages.iter().enumerate() {
            if i > 0 {
                c.img.pix.fill(0);
            }
            let no = super::orbit::PageNo {
                number: i + 1,
                pages: total,
            };
            super::orbit::paint_page(&mut c, &assets, &view, (page, no));
            out.push(c.downscale(w, h));
        }
        Ok(out)
    }
}
