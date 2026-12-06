#![expect(
    clippy::suboptimal_flops,
    reason = "layout and raster math must round exactly like the Go reference, which never fuses multiply-add"
)]
#![expect(
    clippy::unreadable_literal,
    reason = "colours are written as the RRGGBB codes of the reference palette and code points as Unicode table entries"
)]
#![expect(
    clippy::many_single_char_names,
    reason = "geometry keeps the conventional x, y, w, h, r, s, t coordinate names of the reference drawing code"
)]
#![expect(
    clippy::while_float,
    reason = "curve and pattern stepping must accumulate floats in the same order as the reference loops"
)]

mod canvas;
mod color;
mod fallback;
mod geom;
mod image;
mod kyoko;
mod kyoko_polished;
mod layout;
mod mela;
mod mela_rich;
mod num;
mod orbit;
mod orbit_layout;
mod prepare;
mod resample;
mod shapes;
mod smartrows;
mod sopia;
mod sopia_rich;
mod text;
mod theme;
mod tsuzuri;
mod tsuzuri_rich;
mod unicode;

use std::fmt;
use std::sync::OnceLock;

use jpeg_encoder::{ColorType, Encoder, EncodingError, SamplingFactor};
use time::{Date, OffsetDateTime};

use canvas::Canvas;
use image::{IRect, Image};
use text::{FontSet, Fonts};

pub use text::FontError;

#[cfg(test)]
mod tests;

pub const MAX_ITEMS: usize = 100;
pub const MAX_PAGES: usize = 8;
pub const MAX_PAGE_BYTES: usize = 20 << 20;
pub const MAX_ALBUM_BYTES: usize = 30 << 20;
pub const MAX_CONCURRENT_RENDERS: usize = 1;
pub const JPEG_QUALITY: u8 = 85;

const SUPERSAMPLE: f64 = 2.0;
const MAX_PHOTO_DIMENSION: u16 = 4096;
const MAX_PHOTO_PIXELS: usize = 4096 * 4096;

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

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "classic" => Some(Self::Classic),
            "orbit" => Some(Self::Orbit),
            _ => None,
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
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "16x9" => Some(Self::Landscape16x9),
            "4x3" => Some(Self::Landscape4x3),
            "3x4" => Some(Self::Portrait3x4),
            _ => None,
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

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "planned" => Some(Self::Planned),
            "tentative" => Some(Self::Tentative),
            "cancelled" => Some(Self::Cancelled),
            "off" => Some(Self::Off),
            _ => None,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Photo {
    img: Image,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhotoSizeError {
    pub expected: usize,
    pub actual: usize,
}

impl fmt::Display for PhotoSizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "photo has {} bytes, want {}", self.actual, self.expected)
    }
}

impl std::error::Error for PhotoSizeError {}

impl Photo {
    pub fn from_rgba8(width: u16, height: u16, rgba: &[u8]) -> Result<Self, PhotoSizeError> {
        let max_bytes = MAX_PHOTO_PIXELS * 4;
        let expected = usize::from(width)
            .checked_mul(usize::from(height))
            .and_then(|px| px.checked_mul(4));
        let Some(expected) = expected.filter(|&n| {
            width <= MAX_PHOTO_DIMENSION && height <= MAX_PHOTO_DIMENSION && n <= max_bytes
        }) else {
            let cap = usize::from(width.min(MAX_PHOTO_DIMENSION))
                * usize::from(height.min(MAX_PHOTO_DIMENSION))
                * 4;
            return Err(PhotoSizeError {
                expected: cap.min(max_bytes),
                actual: rgba.len(),
            });
        };
        if rgba.len() != expected {
            return Err(PhotoSizeError {
                expected,
                actual: rgba.len(),
            });
        }
        let mut img = Image::new(IRect::new(0, 0, i32::from(width), i32::from(height)));
        for (dst, src) in img
            .pix
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(rgba.as_chunks::<4>().0)
        {
            let a = u32::from(src[3]) * 0x101;
            for k in 0..3 {
                let v = u32::from(src[k]) * 0x101 * a / 0xffff;
                dst[k] = v.to_be_bytes()[2];
            }
            dst[3] = src[3];
        }
        Ok(Self { img })
    }

    const fn image(&self) -> &Image {
        &self.img
    }

    const fn usable(&self) -> bool {
        !self.img.rect.empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemError {
    InvalidTime(String),
    PreviousStart(Box<Self>),
}

impl fmt::Display for ItemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTime(v) => write!(f, "invalid time {v:?}"),
            Self::PreviousStart(_) => f.write_str("previous start"),
        }
    }
}

impl std::error::Error for ItemError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidTime(_) => None,
            Self::PreviousStart(e) => Some(e.as_ref()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InvalidCard {
    Week { start: Date, end: Date },
    TooManyItems(usize),
    Item { number: usize, source: ItemError },
    UnknownVariant { variant: String, format: Format },
    OrbitFormat(Format),
    OrbitVariant(String),
}

impl fmt::Display for InvalidCard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Week { start, end } => write!(f, "week {start}..{end}"),
            Self::TooManyItems(n) => write!(f, "{n} items exceed {MAX_ITEMS}"),
            Self::Item { number, .. } => write!(f, "item {number}"),
            Self::UnknownVariant { variant, format } => {
                write!(
                    f,
                    "unknown variant {variant:?} for format {:?}",
                    format.as_str()
                )
            }
            Self::OrbitFormat(_) => write!(
                f,
                "orbit requires {:?} format",
                Format::Portrait3x4.as_str()
            ),
            Self::OrbitVariant(v) => write!(f, "orbit template has no variant {v:?}"),
        }
    }
}

impl std::error::Error for InvalidCard {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Item { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub enum RenderError {
    InvalidCard(InvalidCard),
    Budget,
    Encode(EncodingError),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidCard(_) => "invalid schedule card",
            Self::Budget => "schedule exceeds image budget",
            Self::Encode(_) => "encode schedule card jpeg",
        })
    }
}

impl std::error::Error for RenderError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidCard(e) => Some(e),
            Self::Encode(e) => Some(e),
            Self::Budget => None,
        }
    }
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
    let mut out = Vec::with_capacity(limit.min(128 << 10));
    let mut enc = Encoder::new(&mut out, JPEG_QUALITY);
    enc.set_sampling_factor(SamplingFactor::F_2_2);
    enc.encode(&img.pix, w, h, ColorType::Rgba)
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
            Template::Orbit => {
                let mut remaining = MAX_ALBUM_BYTES;
                let mut out = Vec::new();
                self.for_each_orbit_page(card, format, |img| {
                    let page = encode(&img, remaining.min(MAX_PAGE_BYTES))?;
                    remaining -= page.len();
                    out.push(page);
                    Ok(())
                })?;
                Ok(out)
            }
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

    fn for_each_orbit_page(
        &self,
        card: &Card,
        format: Format,
        mut on_page: impl FnMut(Image) -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        if let Some(variant) = variant_of(card) {
            return Err(RenderError::InvalidCard(InvalidCard::OrbitVariant(
                variant.to_owned(),
            )));
        }
        if format != Format::Portrait3x4 {
            return Err(RenderError::InvalidCard(InvalidCard::OrbitFormat(format)));
        }
        let fonts = Fonts::new(&self.fonts);
        let mut view = prepare::prepare_week(card, &|c| fonts.covers(c), Template::Orbit)?;
        view.period = orbit_period(card.week_start, card.week_end);
        let pages = orbit_layout::layout(&orbit_layout::pieces(&fonts, &view.days));
        if pages.len() > MAX_PAGES {
            return Err(RenderError::Budget);
        }
        let bg = self.orbit_backdrop(&fonts);
        let (w, h) = format.size();
        let total = pages.len();
        let mut c = Canvas::new(w, h, SUPERSAMPLE, &fonts);
        let assets = orbit::PageAssets::new(&c, bg, &view);
        for (i, page) in pages.iter().enumerate() {
            if i > 0 {
                c.img.pix.fill(0);
            }
            orbit::paint_page(
                &mut c,
                &assets,
                &view,
                (
                    page,
                    orbit::PageNo {
                        number: i + 1,
                        pages: total,
                    },
                ),
            );
            on_page(c.downscale(w, h))?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn paint_orbit(&self, card: &Card, format: Format) -> Result<Vec<Image>, RenderError> {
        let mut out = Vec::new();
        self.for_each_orbit_page(card, format, |img| {
            out.push(img);
            Ok(())
        })?;
        Ok(out)
    }

    fn paint_classic(&self, card: &Card, format: Format) -> Result<Image, RenderError> {
        let (w, h) = format.size();
        let theme = classic_theme(card, format)?;
        let fonts = Fonts::new(&self.fonts);
        let view = prepare::prepare(card, &|c| fonts.covers(c))?;
        let mut c = Canvas::new(w, h, SUPERSAMPLE, &fonts);
        theme::paint(theme, &mut c, &view);
        Ok(c.downscale(w, h))
    }
}
