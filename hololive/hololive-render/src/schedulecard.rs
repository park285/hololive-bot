#![expect(
    clippy::suboptimal_flops,
    reason = "layout and raster math keeps explicit multiplications and additions"
)]
#![expect(
    clippy::unreadable_literal,
    reason = "palette colours are written as RRGGBB hex literals and Unicode code points"
)]
#![expect(
    clippy::many_single_char_names,
    reason = "geometry uses conventional x, y, w, h, r, s, t coordinate names"
)]
#![expect(
    clippy::while_float,
    reason = "curve and pattern stepping accumulates float deltas across geometry loops"
)]

mod fallback;
mod kyoko;
mod kyoko_polished;
mod layout;
mod mela;
mod mela_rich;
mod orbit;
mod orbit_layout;
mod pages;
mod prepare;
mod shapes;
mod smartrows;
mod sopia;
mod sopia_rich;
mod theme;
mod tsuzuri;
mod tsuzuri_rich;

use std::str::FromStr;
use std::sync::{Arc, OnceLock};

use libjpeg_turbo_rs::JpegError;
use thiserror::Error;
use time::{Date, OffsetDateTime};

use crate::Photo;
use crate::draw::canvas::Canvas;
use crate::draw::encode_jpeg;
use crate::draw::image::{Backdrop, Image};
use crate::draw::text::{Fallback, FontSet, Fonts};

pub use crate::draw::MAX_CONCURRENT_RENDERS;
pub use crate::draw::text::FontError;
pub use pages::PageTask;
pub use prepare::same_text;

#[cfg(test)]
mod tests;

pub const MAX_ITEMS: usize = 100;
pub const MAX_PAGES: usize = 8;
pub const MAX_PAGE_BYTES: usize = 20 << 20;
pub const MAX_ALBUM_BYTES: usize = 30 << 20;
pub const JPEG_QUALITY: u8 = 85;

const SUPERSAMPLE: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Template {
    Classic,
    Orbit,
}

impl Template {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Orbit => "orbit",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown schedule card template")]
pub struct ParseTemplateError;

impl FromStr for Template {
    type Err = ParseTemplateError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "classic" => Ok(Self::Classic),
            "orbit" => Ok(Self::Orbit),
            _ => Err(ParseTemplateError),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Landscape16x9,
    Landscape4x3,
    Portrait3x4,
}

impl Format {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Landscape16x9 => "16x9",
            Self::Landscape4x3 => "4x3",
            Self::Portrait3x4 => "3x4",
        }
    }

    #[must_use]
    pub const fn size(self) -> (usize, usize) {
        match self {
            Self::Landscape16x9 => (1600, 900),
            Self::Landscape4x3 => (1440, 1080),
            Self::Portrait3x4 => (1080, 1440),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown schedule card format")]
pub struct ParseFormatError;

impl FromStr for Format {
    type Err = ParseFormatError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "16x9" => Ok(Self::Landscape16x9),
            "4x3" => Ok(Self::Landscape4x3),
            "3x4" => Ok(Self::Portrait3x4),
            _ => Err(ParseFormatError),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Planned,
    Tentative,
    Cancelled,
    Off,
}

impl Status {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Tentative => "tentative",
            Self::Cancelled => "cancelled",
            Self::Off => "off",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown schedule card status")]
pub struct ParseStatusError;

impl FromStr for Status {
    type Err = ParseStatusError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "planned" => Ok(Self::Planned),
            "tentative" => Ok(Self::Tentative),
            "cancelled" => Ok(Self::Cancelled),
            "off" => Ok(Self::Off),
            _ => Err(ParseStatusError),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub day: Date,
    pub start: String,
    pub end: String,
    pub prev_start: String,
    pub moved_from: Option<Date>,
    pub converted: bool,
    pub from_post: bool,
    pub status: Status,
    pub title: String,
    pub with: Vec<String>,
    pub place: String,
    pub tags: Vec<String>,
    pub note: String,
    pub highlight: bool,
}

impl Item {
    #[must_use]
    pub const fn new(day: Date, status: Status) -> Self {
        Self {
            day,
            start: String::new(),
            end: String::new(),
            prev_start: String::new(),
            moved_from: None,
            converted: false,
            from_post: false,
            status,
            title: String::new(),
            with: Vec::new(),
            place: String::new(),
            tags: Vec::new(),
            note: String::new(),
            highlight: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub channel_id: String,
    pub member_name: String,
    pub week_start: Date,
    pub week_end: Date,
    pub extracted_at: OffsetDateTime,
    pub items: Vec<Item>,
    pub photo: Option<Photo>,
    pub variant: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ItemError {
    #[error("invalid time {0:?}")]
    InvalidTime(String),
    #[error("previous start")]
    PreviousStart(#[source] Box<Self>),
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum InvalidCard {
    #[error("week {start}..{end}")]
    Week { start: Date, end: Date },
    #[error("{0} items exceed {MAX_ITEMS}")]
    TooManyItems(usize),
    #[error("item {number}")]
    Item {
        number: usize,
        #[source]
        source: ItemError,
    },
    #[error("unknown variant {variant:?} for format {fmt:?}", fmt = format.as_str())]
    UnknownVariant { variant: String, format: Format },
    #[error("orbit requires {fmt:?} format", fmt = Format::Portrait3x4.as_str())]
    OrbitFormat(Format),
    #[error("orbit template has no variant {0:?}")]
    OrbitVariant(String),
}

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("invalid schedule card")]
    InvalidCard(#[from] InvalidCard),
    #[error("schedule exceeds image budget")]
    Budget,
    #[error("encode schedule card jpeg")]
    Encode(#[from] JpegError),
}

#[must_use]
pub fn variants(channel_id: &str, format: Format, template: Template) -> Vec<&'static str> {
    if template != Template::Classic {
        return Vec::new();
    }
    theme::poster_variants(channel_id, format)
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

fn variant_of(card: &Card) -> Option<&str> {
    card.variant.as_deref().filter(|v| !v.is_empty())
}

fn orbit_period(start: Date, end: Date) -> String {
    let head = format!(
        "{}. {:02}. {:02}",
        start.year(),
        u8::from(start.month()),
        start.day()
    );
    if start.year() == end.year() {
        return format!("{head} — {:02}. {:02}", u8::from(end.month()), end.day());
    }
    format!(
        "{head} — {}. {:02}. {:02}",
        end.year(),
        u8::from(end.month()),
        end.day()
    )
}

fn classic_theme(card: &Card, format: Format) -> Result<theme::Theme, RenderError> {
    let Some(variant) = variant_of(card) else {
        return Ok(theme::theme_for(&card.channel_id));
    };
    theme::poster_variants(&card.channel_id, format)
        .into_iter()
        .find(|(name, _)| *name == variant)
        .map(|(_, t)| t)
        .ok_or_else(|| {
            RenderError::InvalidCard(InvalidCard::UnknownVariant {
                variant: variant.to_owned(),
                format,
            })
        })
}

fn encode(img: &Image, limit: usize) -> Result<Vec<u8>, RenderError> {
    if u16::try_from(img.width()).is_err() || u16::try_from(img.height()).is_err() {
        return Err(RenderError::Budget);
    }
    let out = encode_jpeg(img, JPEG_QUALITY)?;
    if out.len() > limit {
        return Err(RenderError::Budget);
    }
    Ok(out)
}

pub struct Renderer {
    fonts: Arc<FontSet>,
    backdrop: OnceLock<Arc<Backdrop>>,
    backgrounds: theme::Backgrounds,
    dispatch: Option<Box<pages::Dispatch>>,
}

impl Renderer {
    pub fn new() -> Result<Self, FontError> {
        Ok(Self {
            fonts: Arc::new(FontSet::load()?),
            backdrop: OnceLock::new(),
            backgrounds: theme::Backgrounds::new(),
            dispatch: None,
        })
    }

    #[must_use]
    pub fn with_page_dispatch(
        mut self,
        dispatch: impl Fn(PageTask) + Send + Sync + 'static,
    ) -> Self {
        self.dispatch = Some(Box::new(dispatch));
        self
    }

    pub fn render(&self, card: &Card, format: Format) -> Result<Vec<u8>, RenderError> {
        encode(&self.paint_classic(card, format)?, MAX_PAGE_BYTES)
    }

    pub fn render_pages(
        &self,
        card: &Card,
        format: Format,
        template: Template,
    ) -> Result<Vec<Vec<u8>>, RenderError> {
        match template {
            Template::Classic => Ok(vec![self.render(card, format)?]),
            Template::Orbit => self.render_orbit_pages(card, format),
        }
    }

    fn orbit_backdrop(&self, fonts: &Fonts<'_>) -> Arc<Backdrop> {
        Arc::clone(self.backdrop.get_or_init(|| {
            let (w, h) = Format::Portrait3x4.size();
            let mut c = Canvas::new(w, h, 1.0, fonts);
            orbit::backdrop(&mut c);
            let mut backdrop = Canvas::new(w, h, SUPERSAMPLE, fonts);
            crate::draw::resample::approx_bilinear(&mut backdrop.img, &c.img);
            Arc::new(Backdrop::capture(&backdrop.img))
        }))
    }

    fn prepare_orbit<'c>(
        &self,
        card: &'c Card,
        format: Format,
        fonts: &Fonts<'_>,
    ) -> Result<OrbitJob<'c>, RenderError> {
        if let Some(variant) = variant_of(card) {
            return Err(RenderError::InvalidCard(InvalidCard::OrbitVariant(
                variant.to_owned(),
            )));
        }
        if format != Format::Portrait3x4 {
            return Err(RenderError::InvalidCard(InvalidCard::OrbitFormat(format)));
        }
        let mut view = prepare::prepare_week(card, &|c| fonts.covers(c), Template::Orbit)?;
        view.period = orbit_period(card.week_start, card.week_end);
        let pages = orbit_layout::layout(&orbit_layout::pieces(fonts, &view.days));
        if pages.len() > MAX_PAGES {
            return Err(RenderError::Budget);
        }
        let bg = self.orbit_backdrop(fonts);
        Ok(OrbitJob { view, pages, bg })
    }

    fn render_orbit_pages(&self, card: &Card, format: Format) -> Result<Vec<Vec<u8>>, RenderError> {
        let fonts = Fonts::new(&self.fonts, Fallback::ScheduleCard);
        let OrbitJob { view, pages, bg } = self.prepare_orbit(card, format, &fonts)?;
        let (w, h) = format.size();
        let mut canvas = Canvas::new(w, h, SUPERSAMPLE, &fonts);
        let assets = orbit::PageAssets::new(&canvas, bg, view);
        let batch = pages::Batch::new(Arc::clone(&self.fonts), assets, pages);
        batch.render(&mut canvas, self.dispatch.as_deref())
    }

    fn paint_classic(&self, card: &Card, format: Format) -> Result<Image, RenderError> {
        let (w, h) = format.size();
        let theme = classic_theme(card, format)?;
        let fonts = Fonts::new(&self.fonts, Fallback::ScheduleCard);
        let view = prepare::prepare(card, &|c| fonts.covers(c))?;
        let mut c = Canvas::new(w, h, SUPERSAMPLE, &fonts);
        self.backgrounds.paint((theme, format), &mut c, &view);
        Ok(c.downscale(w, h))
    }
}

struct OrbitJob<'c> {
    view: prepare::View<'c>,
    pages: Vec<orbit_layout::Page>,
    bg: Arc<Backdrop>,
}
