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
mod koyori;
mod kyoko;
mod kyoko_polished;
mod layout;
mod mela;
mod mela_rich;
mod prepare;
mod shapes;
mod smartrows;
mod sopia;
mod sopia_rich;
mod theme;
mod tsuzuri;
mod tsuzuri_rich;

use std::str::FromStr;

use hololive_render::Photo;
use hololive_render::draw::canvas::Canvas;
use hololive_render::draw::encode_png;
use hololive_render::draw::image::Image;
use hololive_render::draw::text::{Fallback, FontSet, Fonts};
use png::EncodingError;
use thiserror::Error;
use time::{Date, OffsetDateTime};

pub use hololive_render::draw::MAX_CONCURRENT_RENDERS;
pub use hololive_render::draw::text::FontError;
pub use prepare::same_text;

#[cfg(test)]
mod tests;

pub const MAX_ITEMS: usize = 100;
pub const MAX_PAGE_BYTES: usize = 20 << 20;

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
    pub provisional: bool,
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
    #[error("unknown schedule card variant {variant:?}")]
    UnknownVariant { variant: String },
}

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("invalid schedule card")]
    InvalidCard(#[from] InvalidCard),
    #[error("schedule exceeds image budget")]
    Budget,
    #[error("encode schedule card png")]
    Encode(#[from] EncodingError),
}

#[must_use]
pub fn variants(channel_id: &str) -> Vec<&'static str> {
    theme::poster_variants(channel_id)
        .map(|(name, _)| name)
        .collect()
}

fn variant_of(card: &Card) -> Option<&str> {
    card.variant.as_deref().filter(|v| !v.is_empty())
}

fn classic_theme(card: &Card) -> Result<theme::Theme, RenderError> {
    let Some(variant) = variant_of(card) else {
        return Ok(theme::theme_for(&card.channel_id));
    };
    theme::poster_variants(&card.channel_id)
        .find(|(name, _)| *name == variant)
        .map(|(_, t)| t)
        .ok_or_else(|| {
            RenderError::InvalidCard(InvalidCard::UnknownVariant {
                variant: variant.to_owned(),
            })
        })
}

pub struct Renderer {
    fonts: FontSet,
    backgrounds: theme::Backgrounds,
}

impl Renderer {
    pub fn new() -> Result<Self, FontError> {
        Ok(Self {
            fonts: FontSet::load()?,
            backgrounds: theme::Backgrounds::new(),
        })
    }

    pub fn render(&self, card: &Card) -> Result<Vec<u8>, RenderError> {
        let out = encode_png(&self.paint_classic(card)?)?;
        if out.len() > MAX_PAGE_BYTES {
            return Err(RenderError::Budget);
        }
        Ok(out)
    }

    fn paint_canvas<'a>(
        &self,
        card: &Card,
        fonts: &'a Fonts<'a>,
        canvas: impl FnOnce(&'a Fonts<'a>) -> Canvas<'a>,
    ) -> Result<Canvas<'a>, RenderError> {
        let theme = classic_theme(card)?;
        let view = prepare::prepare(card, &|c| fonts.covers(c))?;
        let mut canvas = canvas(fonts);
        self.backgrounds.paint(theme, &mut canvas, &view);
        Ok(canvas)
    }

    fn paint_classic(&self, card: &Card) -> Result<Image, RenderError> {
        let fonts = Fonts::new(&self.fonts, Fallback::ScheduleCard);
        Ok(self.paint_canvas(card, &fonts, Canvas::card)?.img)
    }

    #[cfg(test)]
    fn drawn_text(
        &self,
        card: &Card,
    ) -> Result<Vec<hololive_render::draw::canvas::DrawnText>, RenderError> {
        let fonts = Fonts::new(&self.fonts, Fallback::ScheduleCard);
        Ok(self
            .paint_canvas(card, &fonts, Canvas::recording_card)?
            .drawn_text
            .unwrap_or_default())
    }
}
