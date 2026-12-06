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
mod prepare;
mod shapes;
mod smartrows;
mod sopia;
mod sopia_rich;
mod theme;
mod tsuzuri;
mod tsuzuri_rich;

use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use jpeg_encoder::EncodingError;
use thiserror::Error;
use time::{Date, OffsetDateTime};

use crate::Photo;
use crate::draw::canvas::Canvas;
use crate::draw::encode_jpeg;
use crate::draw::image::Image;
use crate::draw::text::{Fallback, FontSet, Fonts};

pub use crate::draw::text::FontError;

#[cfg(test)]
mod tests;

pub const MAX_ITEMS: usize = 100;
pub const MAX_PAGES: usize = 8;
pub const MAX_PAGE_BYTES: usize = 20 << 20;
pub const MAX_ALBUM_BYTES: usize = 30 << 20;
pub const MAX_CONCURRENT_RENDERS: usize = 1;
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
    Encode(#[from] EncodingError),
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
    let (Ok(w), Ok(h)) = (u16::try_from(img.width()), u16::try_from(img.height())) else {
        return Err(RenderError::Budget);
    };
    let out = encode_jpeg(&img.pix, (w, h), JPEG_QUALITY, limit.min(128 << 10))
        .map_err(RenderError::Encode)?;
    if out.len() > limit {
        return Err(RenderError::Budget);
    }
    Ok(out)
}

pub struct Renderer {
    fonts: FontSet,
    backdrop: OnceLock<Image>,
}

impl Renderer {
    pub fn new() -> Result<Self, FontError> {
        Ok(Self {
            fonts: FontSet::load()?,
            backdrop: OnceLock::new(),
        })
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

    fn orbit_backdrop(&self, fonts: &Fonts<'_>) -> &Image {
        self.backdrop.get_or_init(|| {
            let (w, h) = Format::Portrait3x4.size();
            let mut c = Canvas::new(w, h, 1.0, fonts);
            orbit::backdrop(&mut c);
            c.img
        })
    }

    fn prepare_orbit<'s, 'c>(
        &'s self,
        card: &'c Card,
        format: Format,
        fonts: &Fonts<'_>,
    ) -> Result<OrbitJob<'s, 'c>, RenderError> {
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
        let total = pages.len();
        let template_canvas = Canvas::new(w, h, SUPERSAMPLE, &fonts);
        let assets = orbit::PageAssets::new(&template_canvas, bg, &view);
        if total <= 1 {
            return render_orbit_single(template_canvas, &assets, &view, &pages);
        }
        drop(template_canvas);
        let workers = total.min(
            std::thread::available_parallelism()
                .map_or(4, std::num::NonZeroUsize::get)
                .min(4),
        );
        let shared = OrbitShared {
            font_set: &self.fonts,
            assets: &assets,
            view: &view,
            pages: &pages,
            size: (w, h),
        };
        let slots = spawn_orbit_workers(&shared, workers, total);
        collect_orbit_pages(slots)
    }

    #[cfg(test)]
    fn paint_orbit(&self, card: &Card, format: Format) -> Result<Vec<Image>, RenderError> {
        let fonts = Fonts::new(&self.fonts, Fallback::ScheduleCard);
        let OrbitJob { view, pages, bg } = self.prepare_orbit(card, format, &fonts)?;
        let (w, h) = format.size();
        let total = pages.len();
        let mut c = Canvas::new(w, h, SUPERSAMPLE, &fonts);
        let assets = orbit::PageAssets::new(&c, bg, &view);
        let mut out = Vec::with_capacity(total);
        for (i, page) in pages.iter().enumerate() {
            if i > 0 {
                c.img.pix.fill(0);
            }
            let no = orbit::PageNo {
                number: i + 1,
                pages: total,
            };
            orbit::paint_page(&mut c, &assets, &view, (page, no));
            out.push(c.downscale(w, h));
        }
        Ok(out)
    }

    fn paint_classic(&self, card: &Card, format: Format) -> Result<Image, RenderError> {
        let (w, h) = format.size();
        let theme = classic_theme(card, format)?;
        let fonts = Fonts::new(&self.fonts, Fallback::ScheduleCard);
        let view = prepare::prepare(card, &|c| fonts.covers(c))?;
        let mut c = Canvas::new(w, h, SUPERSAMPLE, &fonts);
        theme::paint(theme, &mut c, &view);
        Ok(c.downscale(w, h))
    }
}

type PageSlot = Mutex<Option<Result<Vec<u8>, RenderError>>>;

struct OrbitJob<'s, 'c> {
    view: prepare::View<'c>,
    pages: Vec<orbit_layout::Page>,
    bg: &'s Image,
}

struct OrbitShared<'a> {
    font_set: &'a FontSet,
    assets: &'a orbit::PageAssets<'a>,
    view: &'a prepare::View<'a>,
    pages: &'a [orbit_layout::Page],
    size: (usize, usize),
}

fn spawn_orbit_workers(shared: &OrbitShared<'_>, workers: usize, total: usize) -> Vec<PageSlot> {
    let next = AtomicUsize::new(0);
    let slots: Vec<PageSlot> = (0..total).map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| render_orbit_worker(shared, &next, &slots));
        }
    });
    slots
}

fn render_orbit_single(
    mut c: Canvas<'_>,
    assets: &orbit::PageAssets<'_>,
    view: &prepare::View<'_>,
    pages: &[orbit_layout::Page],
) -> Result<Vec<Vec<u8>>, RenderError> {
    let (w, h) = Format::Portrait3x4.size();
    let total = pages.len();
    let mut out = Vec::with_capacity(total);
    let mut remaining = MAX_ALBUM_BYTES;
    for (i, page) in pages.iter().enumerate() {
        let no = orbit::PageNo {
            number: i + 1,
            pages: total,
        };
        orbit::paint_page(&mut c, assets, view, (page, no));
        let encoded = encode(&c.downscale(w, h), remaining.min(MAX_PAGE_BYTES))?;
        remaining -= encoded.len();
        out.push(encoded);
    }
    Ok(out)
}

fn render_orbit_worker(shared: &OrbitShared<'_>, next: &AtomicUsize, slots: &[PageSlot]) {
    let (w, h) = shared.size;
    let fonts = Fonts::new(shared.font_set, Fallback::ScheduleCard);
    let mut c = Canvas::new(w, h, SUPERSAMPLE, &fonts);
    let total = shared.pages.len();
    let mut first = true;
    loop {
        let i = next.fetch_add(1, Ordering::Relaxed);
        if i >= total {
            break;
        }
        if !first {
            c.img.pix.fill(0);
        }
        first = false;
        let no = orbit::PageNo {
            number: i + 1,
            pages: total,
        };
        orbit::paint_page(&mut c, shared.assets, shared.view, (&shared.pages[i], no));
        let encoded = encode(&c.downscale(w, h), MAX_PAGE_BYTES);
        *slots[i].lock().unwrap_or_else(PoisonError::into_inner) = Some(encoded);
    }
}

fn collect_orbit_pages(slots: Vec<PageSlot>) -> Result<Vec<Vec<u8>>, RenderError> {
    let mut remaining = MAX_ALBUM_BYTES;
    let mut out = Vec::with_capacity(slots.len());
    for slot in slots {
        let page = slot
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .ok_or(RenderError::Budget)??;
        if page.len() > remaining {
            return Err(RenderError::Budget);
        }
        remaining -= page.len();
        out.push(page);
    }
    Ok(out)
}
