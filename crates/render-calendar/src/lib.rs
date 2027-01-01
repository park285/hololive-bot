#![expect(
    clippy::suboptimal_flops,
    reason = "layout and raster math keeps explicit multiplications and additions"
)]
#![expect(
    clippy::many_single_char_names,
    reason = "pixel and geometry code uses conventional x, y, r, g, b, a, c, s coordinate names"
)]
#![expect(
    clippy::unreadable_literal,
    reason = "palette constants are written as RRGGBB hex literals"
)]

mod gfx;
mod layout;
mod model;
mod page;
mod palette;
mod poster;
mod poster_cells;
mod poster_index;
mod prism;
mod prism_grid;
mod prism_index;
mod prism_palette;

use std::sync::{Arc, OnceLock};

use hololive_render::draw::canvas::Canvas;
use hololive_render::draw::encode_png;
use hololive_render::draw::image::{Backdrop, Image};
use hololive_render::draw::text::{Fallback, Fonts};
use png::EncodingError;
use thiserror::Error;

pub use hololive_render::draw::MAX_CONCURRENT_RENDERS;
pub use hololive_render::draw::text::{FontError, FontSet};

#[cfg(test)]
mod tests;

pub use hololive_render::{OUTPUT_HEIGHT, OUTPUT_WIDTH};
pub use page::{
    DEFAULT_EMPTY_TEXT, DEFAULT_UNKNOWN_NAME, Entry, Kind, Member, Page, PageKind, Theme,
};

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("encode calendar png")]
    Encode(#[from] EncodingError),
}

pub struct Renderer {
    fonts: Arc<FontSet>,
    skies: [OnceLock<Backdrop>; 2],
}

impl Renderer {
    pub fn new() -> Result<Self, FontError> {
        Ok(Self::with_fonts(Arc::new(FontSet::load()?)))
    }

    #[must_use]
    pub const fn with_fonts(fonts: Arc<FontSet>) -> Self {
        Self {
            fonts,
            skies: [const { OnceLock::new() }; 2],
        }
    }

    pub fn render(&self, page: &Page) -> Result<Vec<u8>, RenderError> {
        let img = self.paint(page);
        encode_png(&img).map_err(RenderError::Encode)
    }

    fn paint(&self, page: &Page) -> Image {
        let fonts = Fonts::new(&self.fonts, Fallback::Calendar);
        let spec = model::Spec::new(page);
        let mut c = Canvas::card(&fonts);
        if page.theme == Theme::PrismDaylight {
            prism::paint(&mut c, &spec, &self.skies[usize::from(spec.is_bday)]);
        } else {
            poster::paint(&mut c, &spec, page.theme);
        }
        c.img
    }
}
