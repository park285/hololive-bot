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

use std::str::FromStr;
use std::sync::{Arc, OnceLock};

use libjpeg_turbo_rs::JpegError;
use thiserror::Error;
use time::Month;

use crate::Photo;
use crate::draw::canvas::Canvas;
use crate::draw::encode_jpeg;
use crate::draw::image::{Backdrop, Image};
use crate::draw::text::{Fallback, FontSet, Fonts};

pub use crate::draw::MAX_CONCURRENT_RENDERS;
pub use crate::draw::text::FontError;

#[cfg(test)]
mod tests;

pub const OUTPUT_WIDTH: usize = 1080;
pub const OUTPUT_HEIGHT: usize = 1440;
pub const JPEG_QUALITY: u8 = 85;
pub const DEFAULT_EMPTY_TEXT: &str = "등록된 기념일이 없습니다.";
pub const DEFAULT_UNKNOWN_NAME: &str = "알 수 없음";

const SUPERSAMPLE: f64 = 2.0;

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
    pub fn normalize(value: &str) -> Self {
        value.parse().unwrap_or(Self::PrismDaylight)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown calendar theme")]
pub struct ParseThemeError;

impl FromStr for Theme {
    type Err = ParseThemeError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::POOL
            .into_iter()
            .find(|t| t.as_str() == value)
            .ok_or(ParseThemeError)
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown calendar entry kind")]
pub struct ParseKindError;

impl FromStr for Kind {
    type Err = ParseKindError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "birthday" => Ok(Self::Birthday),
            "anniversary" => Ok(Self::Anniversary),
            _ => Err(ParseKindError),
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

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("encode calendar jpeg")]
    Encode(#[from] JpegError),
}

pub struct Renderer {
    fonts: FontSet,
    skies: [OnceLock<Backdrop>; 2],
}

impl Renderer {
    pub fn new() -> Result<Self, FontError> {
        Ok(Self {
            fonts: FontSet::load()?,
            skies: [const { OnceLock::new() }; 2],
        })
    }

    pub fn render(&self, page: &Page) -> Result<Vec<u8>, RenderError> {
        let img = self.paint(page);
        encode_jpeg(&img, JPEG_QUALITY).map_err(RenderError::Encode)
    }

    fn paint(&self, page: &Page) -> Image {
        let fonts = Fonts::new(&self.fonts, Fallback::Calendar);
        let spec = model::Spec::new(page);
        let mut c = Canvas::new(OUTPUT_WIDTH, OUTPUT_HEIGHT, SUPERSAMPLE, &fonts);
        if page.theme == Theme::PrismDaylight {
            prism::paint(&mut c, &spec, &self.skies[usize::from(spec.is_bday)]);
        } else {
            poster::paint(&mut c, &spec, page.theme);
        }
        c.downscale(OUTPUT_WIDTH, OUTPUT_HEIGHT)
    }
}
