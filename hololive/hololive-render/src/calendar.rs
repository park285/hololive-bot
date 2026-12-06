#![expect(
    clippy::suboptimal_flops,
    reason = "layout and raster math must round exactly like the Go reference, which never fuses multiply-add"
)]
#![expect(
    clippy::many_single_char_names,
    reason = "pixel and geometry code keeps the x, y, r, g, b, a, c, s names of the reference drawing code"
)]
#![expect(
    clippy::unreadable_literal,
    reason = "colours are written as the RRGGBB codes of the reference palette"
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

use std::fmt;
use std::sync::Arc;

use jpeg_encoder::EncodingError;
use time::Month;

use crate::Photo;
use crate::draw::canvas::Canvas;
use crate::draw::encode_jpeg;
use crate::draw::image::Image;
use crate::draw::text::{Fallback, FontSet, Fonts};

pub use crate::draw::text::FontError;

#[cfg(test)]
mod tests;

pub const OUTPUT_WIDTH: usize = 1080;
pub const OUTPUT_HEIGHT: usize = 1440;
pub const JPEG_QUALITY: u8 = 85;
pub const MAX_CONCURRENT_RENDERS: usize = 1;
pub const DEFAULT_EMPTY_TEXT: &str = "등록된 기념일이 없습니다.";
pub const DEFAULT_UNKNOWN_NAME: &str = "알 수 없음";

const SUPERSAMPLE: f64 = 2.0;
const JPEG_SIZE: (u16, u16) = (1080, 1440);
const JPEG_CAPACITY: usize = 128 << 10;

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

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::POOL.into_iter().find(|t| t.as_str() == value)
    }

    #[must_use]
    pub fn normalize(value: &str) -> Self {
        Self::parse(value).unwrap_or(Self::PrismDaylight)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Birthday,
    Anniversary,
}

impl Kind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Birthday => "birthday",
            Self::Anniversary => "anniversary",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "birthday" => Some(Self::Birthday),
            "anniversary" => Some(Self::Anniversary),
            _ => None,
        }
    }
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageEntries {
    pub kind: PageKind,
    pub entries: Vec<Entry>,
}

#[must_use]
pub fn split_pages(entries: Vec<Entry>) -> Vec<PageEntries> {
    if entries.is_empty() {
        return vec![PageEntries {
            kind: PageKind::Empty,
            entries: Vec::new(),
        }];
    }
    let (birthdays, anniversaries): (Vec<_>, Vec<_>) =
        entries.into_iter().partition(|e| e.kind == Kind::Birthday);
    [
        PageEntries {
            kind: PageKind::Birthday,
            entries: birthdays,
        },
        PageEntries {
            kind: PageKind::Anniversary,
            entries: anniversaries,
        },
    ]
    .into_iter()
    .filter(|p| !p.entries.is_empty())
    .collect()
}

#[derive(Debug)]
pub enum RenderError {
    Encode(EncodingError),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Encode(_) => f.write_str("encode calendar jpeg"),
        }
    }
}

impl std::error::Error for RenderError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Encode(e) => Some(e),
        }
    }
}

pub struct Renderer {
    fonts: FontSet,
}

impl Renderer {
    pub fn new() -> Result<Self, FontError> {
        Ok(Self {
            fonts: FontSet::load()?,
        })
    }

    pub fn render(&self, page: &Page) -> Result<Vec<u8>, RenderError> {
        let img = self.paint(page);
        encode_jpeg(&img.pix, JPEG_SIZE, JPEG_QUALITY, JPEG_CAPACITY).map_err(RenderError::Encode)
    }

    fn paint(&self, page: &Page) -> Image {
        let fonts = Fonts::new(&self.fonts, Fallback::Calendar);
        let spec = model::Spec::new(page);
        let mut c = Canvas::new(OUTPUT_WIDTH, OUTPUT_HEIGHT, SUPERSAMPLE, &fonts);
        if page.theme == Theme::PrismDaylight {
            prism::paint(&mut c, &spec);
        } else {
            poster::paint(&mut c, &spec, page.theme);
        }
        c.downscale(OUTPUT_WIDTH, OUTPUT_HEIGHT)
    }
}
