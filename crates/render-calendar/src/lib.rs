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
mod palette;
mod poster;
mod poster_cells;
mod poster_index;
mod prism;
mod prism_grid;
mod prism_index;

use std::sync::{Arc, OnceLock};

use hololive_render::Photo;
use hololive_render::draw::canvas::Canvas;
use hololive_render::draw::encode_png;
use hololive_render::draw::image::{Backdrop, Image};
use hololive_render::draw::text::{Fallback, Fonts};
use png::EncodingError;
use thiserror::Error;
use time::Month;

pub use hololive_render::draw::MAX_CONCURRENT_RENDERS;
pub use hololive_render::draw::text::{FontError, FontSet};

#[cfg(test)]
mod tests;

pub use hololive_render::{OUTPUT_HEIGHT, OUTPUT_WIDTH};
pub const DEFAULT_EMPTY_TEXT: &str = "등록된 기념일이 없습니다.";
pub const DEFAULT_UNKNOWN_NAME: &str = "알 수 없음";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Theme {
    PrismDaylight,
    ShirokamiRisograph,
    SakuraSoraPress,
    MuseumArchive,
    CreamBromide,
    KurokamiRisograph,
    HoloStage,
}

impl Theme {
    pub const POOL: [Self; 7] = [
        Self::PrismDaylight,
        Self::ShirokamiRisograph,
        Self::SakuraSoraPress,
        Self::MuseumArchive,
        Self::CreamBromide,
        Self::KurokamiRisograph,
        Self::HoloStage,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PrismDaylight => "prism_daylight",
            Self::ShirokamiRisograph => "shirokami_risograph",
            Self::SakuraSoraPress => "sakura_sora_press",
            Self::MuseumArchive => "museum_archive",
            Self::CreamBromide => "cream_bromide",
            Self::KurokamiRisograph => "kurokami_risograph",
            Self::HoloStage => "holo_stage",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Birthday,
    Anniversary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PageKind {
    Empty,
    Birthday,
    Anniversary,
}

impl PageKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Birthday => "birthday",
            Self::Anniversary => "anniversary",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub short_korean_name: String,
    pub name_ko: String,
    pub name: String,
    pub unit: Option<String>,
    pub photo: Option<Arc<Photo>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub day: i32,
    pub kind: Kind,
    pub ordinal: i32,
    pub member: Option<Member>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub year: i32,
    pub month: Month,
    pub kind: PageKind,
    pub theme: Theme,
    pub entries: Vec<Entry>,
    pub empty_text: String,
    pub unknown_name: String,
}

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
