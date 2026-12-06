use std::fmt;

use serde::{Deserialize, Deserializer};

use super::text::has_control;
use crate::scheduleposter::{MAX_CHANGE_ITEMS, MAX_ROWS, RowStatus, Term};

const MAX_RESPONSE_BYTES: usize = 512 << 10;

pub(super) fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

fn kept_items<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let items: Option<Vec<String>> = Option::deserialize(deserializer)?;
    Ok(items
        .unwrap_or_default()
        .into_iter()
        .filter(|item| !item.trim().is_empty() || has_control(item))
        .collect())
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ExtractedRow {
    #[serde(default, deserialize_with = "null_default")]
    pub date: String,
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub end: Option<String>,
    #[serde(default)]
    pub tz: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub status: String,
    #[serde(default, deserialize_with = "null_default")]
    pub text: String,
    #[serde(default, deserialize_with = "null_default")]
    pub badges: Vec<String>,
    #[serde(skip)]
    pub updates: Vec<String>,
    #[serde(skip)]
    pub disagreements: Vec<String>,
}

impl ExtractedRow {
    pub(super) fn row_status(&self) -> Option<RowStatus> {
        RowStatus::parse(&self.status)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TermOut {
    #[serde(default, deserialize_with = "null_default")]
    pub source: String,
    #[serde(default, deserialize_with = "null_default")]
    pub ko: String,
    #[serde(default, deserialize_with = "null_default")]
    pub basis: String,
}

impl TermOut {
    pub(super) fn term(&self) -> Term {
        Term {
            source: self.source.clone(),
            ko: self.ko.clone(),
            basis: self.basis.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TranslatedRow {
    #[serde(default, deserialize_with = "null_default")]
    pub index: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub title_ko: String,
    #[serde(default, deserialize_with = "kept_items")]
    pub with_ko: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub place_ko: String,
    #[serde(default, deserialize_with = "kept_items")]
    pub tags_ko: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub note_ko: String,
    #[serde(default, deserialize_with = "null_default")]
    pub terms: Vec<TermOut>,
    #[serde(default, deserialize_with = "null_default")]
    pub doubt_ko: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MatchItem {
    #[serde(default)]
    pub row: Option<i64>,
    #[serde(default, deserialize_with = "null_default")]
    pub date: String,
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub tz: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub status: String,
    #[serde(default, deserialize_with = "null_default")]
    pub text: String,
    #[serde(default, deserialize_with = "null_default")]
    pub evidence: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PrintedPeriod {
    #[serde(default, deserialize_with = "null_default")]
    pub first_month: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub first_day: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub first_weekday: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub last_month: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub last_day: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub last_weekday: i64,
}

impl fmt::Display for PrintedPeriod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{{FirstMonth:{} FirstDay:{} FirstWeekday:{} LastMonth:{} LastDay:{} LastWeekday:{}}}",
            self.first_month,
            self.first_day,
            self.first_weekday,
            self.last_month,
            self.last_day,
            self.last_weekday
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DecodeError {
    TooLarge,
    Malformed(String),
    Missing,
    TooMany(usize),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "response exceeds {MAX_RESPONSE_BYTES} bytes"),
            Self::Malformed(detail) => write!(f, "response does not decode: {detail}"),
            Self::Missing => f.write_str("response has no list"),
            Self::TooMany(count) => write!(f, "response has {count} entries, more than allowed"),
        }
    }
}

impl std::error::Error for DecodeError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RowsEnvelope<T> {
    #[serde(default = "Option::default")]
    rows: Option<Vec<T>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemsEnvelope {
    #[serde(default)]
    items: Option<Vec<MatchItem>>,
}

const fn bounded(text: &str) -> Result<(), DecodeError> {
    if text.len() > MAX_RESPONSE_BYTES {
        return Err(DecodeError::TooLarge);
    }
    Ok(())
}

fn malformed(error: &serde_json::Error) -> DecodeError {
    DecodeError::Malformed(super::text::clip(&error.to_string()))
}

pub(super) fn decode_rows<T: for<'de> Deserialize<'de>>(text: &str) -> Result<Vec<T>, DecodeError> {
    bounded(text)?;
    let envelope: Option<RowsEnvelope<T>> =
        serde_json::from_str(text).map_err(|e| malformed(&e))?;
    let rows = envelope.and_then(|e| e.rows).ok_or(DecodeError::Missing)?;
    if rows.len() > MAX_ROWS {
        return Err(DecodeError::TooMany(rows.len()));
    }
    Ok(rows)
}

pub(super) fn decode_items(text: &str) -> Result<Vec<MatchItem>, DecodeError> {
    bounded(text)?;
    let envelope: Option<ItemsEnvelope> = serde_json::from_str(text).map_err(|e| malformed(&e))?;
    let items = envelope.and_then(|e| e.items).ok_or(DecodeError::Missing)?;
    if items.len() > usize::try_from(MAX_CHANGE_ITEMS).unwrap_or_default() {
        return Err(DecodeError::TooMany(items.len()));
    }
    Ok(items)
}

pub(super) fn decode_period(text: &str) -> Option<PrintedPeriod> {
    serde_json::from_str::<Option<PrintedPeriod>>(text)
        .ok()
        .map(Option::unwrap_or_default)
}
