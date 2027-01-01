use hololive_render::Photo;
use png::EncodingError;
use thiserror::Error;
use time::{Date, OffsetDateTime};

pub const MAX_ITEMS: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum Status {
    Planned,
    Tentative,
    Cancelled,
    Off,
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
