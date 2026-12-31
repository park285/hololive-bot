use std::collections::{HashMap, HashSet};

use hololive_model::contracts::eventgrade::Score;
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;
use zeroize::Zeroizing;

use super::crypto::UPSTREAM_LIMIT;
use super::wire::{WireBinding, WireChapter, WireRank};

const MAX_FIELDS: usize = 1024;
const MAX_CHAPTERS: usize = 128;
const MAX_EVENTS: usize = 128;
const MAX_GRADES: usize = 32;
const MAX_TIMESTAMP_MS: u64 = 8_640_000_000_000_000;
const SECONDS_THRESHOLD: u64 = 100_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtoError {
    Varint,
    Limit,
    Tag,
    Type,
    Length,
    Fixed64,
    Fixed32,
    Wire,
    Duplicate,
    Utf8,
    Timestamp,
    CatalogLimit,
    ChapterContract,
    GradeResult,
    GradeRange,
    GradeCutoffs,
    Authentication,
    Master,
}

impl ProtoError {
    pub const fn status_code(self) -> &'static str {
        match self {
            Self::Timestamp => "upstream_timestamp",
            Self::CatalogLimit => "upstream_catalog_limit",
            Self::ChapterContract => "upstream_chapter_contract",
            Self::GradeResult => "upstream_grade_result",
            Self::GradeRange => "upstream_grade_range",
            Self::GradeCutoffs => "upstream_grade_cutoffs",
            Self::Authentication => "upstream_authentication",
            Self::Master => "upstream_master",
            Self::Varint
            | Self::Limit
            | Self::Tag
            | Self::Type
            | Self::Length
            | Self::Fixed64
            | Self::Fixed32
            | Self::Wire
            | Self::Duplicate
            | Self::Utf8 => "upstream_protocol",
        }
    }
}

#[derive(Clone, Copy)]
enum Rule {
    ScalarInt,
    ScalarBytes,
    RepeatedBytes(usize),
}

enum Value<'a> {
    Int(u64),
    Bytes(&'a [u8]),
    Repeated(Vec<&'a [u8]>),
}

const CATALOG_SCHEMA: [(u32, Rule); 1] = [(1, Rule::RepeatedBytes(MAX_EVENTS))];
const EVENT_SCHEMA: [(u32, Rule); 5] = [
    (1, Rule::ScalarBytes),
    (2, Rule::ScalarInt),
    (4, Rule::ScalarInt),
    (5, Rule::ScalarInt),
    (14, Rule::ScalarBytes),
];
const MARATHON_SCHEMA: [(u32, Rule); 3] = [
    (3, Rule::ScalarInt),
    (4, Rule::RepeatedBytes(MAX_CHAPTERS)),
    (5, Rule::ScalarInt),
];
const CHAPTER_SCHEMA: [(u32, Rule); 3] = [
    (1, Rule::ScalarBytes),
    (4, Rule::ScalarInt),
    (15, Rule::ScalarInt),
];
const GRADE_SCHEMA: [(u32, Rule); 1] = [(1, Rule::ScalarBytes)];
const RANKING_SCHEMA: [(u32, Rule); 1] = [(4, Rule::RepeatedBytes(MAX_GRADES))];
const CUTOFF_SCHEMA: [(u32, Rule); 2] = [(1, Rule::ScalarInt), (2, Rule::ScalarInt)];
const LOGIN_SCHEMA: [(u32, Rule); 2] = [(1, Rule::ScalarBytes), (2, Rule::ScalarInt)];
const MASTER_SCHEMA: [(u32, Rule); 1] = [(1, Rule::ScalarBytes)];

pub fn encode_varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 128 {
        out.push(((value & 127) as u8) | 128);
        value >>= 7;
    }
    out.push(value.to_le_bytes()[0]);
}

pub fn encode_string_field(tag: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 12);
    encode_varint((u64::from(tag) << 3) | 2, &mut out);
    encode_varint(data.len() as u64, &mut out);
    out.extend_from_slice(data);
    out
}

fn read_varint(buffer: &[u8], offset: &mut usize) -> Result<u64, ProtoError> {
    let start = *offset;
    let mut value = 0u64;
    let mut shift = 0u32;
    let limit = buffer.len().min(start + 10);
    for (index, &byte) in buffer[start..limit].iter().enumerate() {
        if index == 9 && byte > 1 {
            return Err(ProtoError::Varint);
        }
        value |= u64::from(byte & 127) << shift;
        if (byte & 128) == 0 {
            *offset = start + index + 1;
            return Ok(value);
        }
        shift += 7;
    }
    Err(ProtoError::Varint)
}

fn decode_fields<'a>(
    buffer: &'a [u8],
    schema: &[(u32, Rule)],
) -> Result<HashMap<u32, Value<'a>>, ProtoError> {
    if buffer.len() > UPSTREAM_LIMIT {
        return Err(ProtoError::Limit);
    }
    let mut result: HashMap<u32, Value<'a>> = HashMap::new();
    let mut offset = 0usize;
    let mut count = 0usize;
    while offset < buffer.len() {
        count += 1;
        if count > MAX_FIELDS {
            return Err(ProtoError::Limit);
        }
        let key = read_varint(buffer, &mut offset)?;
        let tag_u64 = key >> 3;
        let wire = key & 7;
        if tag_u64 < 1 || key > u64::from(u32::MAX) {
            return Err(ProtoError::Tag);
        }
        let tag = u32::try_from(tag_u64).map_err(|_| ProtoError::Tag)?;
        let rule = schema
            .iter()
            .find_map(|&(candidate, rule)| (candidate == tag).then_some(rule));
        if let Some(rule) = rule {
            let expected_wire = match rule {
                Rule::ScalarInt => 0,
                Rule::ScalarBytes | Rule::RepeatedBytes(_) => 2,
            };
            if wire != expected_wire {
                return Err(ProtoError::Type);
            }
        }
        match wire {
            0 => {
                let value = read_varint(buffer, &mut offset)?;
                if matches!(rule, Some(Rule::ScalarInt)) {
                    if result.contains_key(&tag) {
                        return Err(ProtoError::Duplicate);
                    }
                    result.insert(tag, Value::Int(value));
                }
            }
            2 => {
                let length = read_varint(buffer, &mut offset)?;
                let length = usize::try_from(length).map_err(|_| ProtoError::Length)?;
                if length > buffer.len() - offset {
                    return Err(ProtoError::Length);
                }
                let end = offset + length;
                let slice = &buffer[offset..end];
                offset = end;
                match rule {
                    None => {}
                    Some(Rule::ScalarBytes) => {
                        if result.contains_key(&tag) {
                            return Err(ProtoError::Duplicate);
                        }
                        result.insert(tag, Value::Bytes(slice));
                    }
                    Some(Rule::RepeatedBytes(cap)) => match result.get_mut(&tag) {
                        None => {
                            result.insert(tag, Value::Repeated(vec![slice]));
                        }
                        Some(Value::Repeated(records)) => {
                            if records.len() >= cap {
                                return Err(ProtoError::Limit);
                            }
                            records.push(slice);
                        }
                        Some(_) => return Err(ProtoError::Type),
                    },
                    Some(Rule::ScalarInt) => return Err(ProtoError::Type),
                }
            }
            1 => {
                if offset + 8 > buffer.len() {
                    return Err(ProtoError::Fixed64);
                }
                offset += 8;
            }
            5 => {
                if offset + 4 > buffer.len() {
                    return Err(ProtoError::Fixed32);
                }
                offset += 4;
            }
            _ => return Err(ProtoError::Wire),
        }
    }
    Ok(result)
}

fn string_field<'a>(fields: &HashMap<u32, Value<'a>>, tag: u32) -> Result<&'a str, ProtoError> {
    match fields.get(&tag) {
        None => Ok(""),
        Some(Value::Bytes(bytes)) => std::str::from_utf8(bytes).map_err(|_| ProtoError::Utf8),
        Some(_) => Err(ProtoError::Type),
    }
}

fn bytes_field<'a>(fields: &HashMap<u32, Value<'a>>, tag: u32) -> Option<&'a [u8]> {
    match fields.get(&tag) {
        Some(Value::Bytes(bytes)) => Some(bytes),
        _ => None,
    }
}

fn repeated_field<'a>(fields: &'a HashMap<u32, Value<'a>>, tag: u32) -> &'a [&'a [u8]] {
    match fields.get(&tag) {
        Some(Value::Repeated(items)) => items.as_slice(),
        _ => &[],
    }
}

fn int_field(fields: &HashMap<u32, Value<'_>>, tag: u32) -> u64 {
    match fields.get(&tag) {
        Some(Value::Int(value)) => *value,
        _ => 0,
    }
}

pub fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub fn valid_printable(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && value.bytes().all(|byte| matches!(byte, b'!'..=b'~'))
}

fn millis_timestamp(value: u64) -> Result<Timestamp, ProtoError> {
    let milliseconds = if value < SECONDS_THRESHOLD {
        value.saturating_mul(1000)
    } else {
        value
    };
    if milliseconds > MAX_TIMESTAMP_MS {
        return Err(ProtoError::Timestamp);
    }
    let nanos = i128::from(milliseconds) * 1_000_000;
    let dt = OffsetDateTime::from_unix_timestamp_nanos(nanos).map_err(|_| ProtoError::Timestamp)?;
    Timestamp::new(dt).ok_or(ProtoError::Timestamp)
}

pub fn timestamp_from_unix_ms(millis: i64) -> Option<Timestamp> {
    let dt = OffsetDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000).ok()?;
    Timestamp::new(dt)
}

pub struct CatalogSnapshot {
    pub chapters: Vec<WireChapter>,
    pub bindings: Vec<WireBinding>,
    pub conflicts: Vec<String>,
}

pub fn parse_event_catalog_snapshot(proto: &[u8]) -> Result<CatalogSnapshot, ProtoError> {
    let mut chapters = Vec::new();
    let mut owner_order: Vec<(String, String)> = Vec::new();
    let mut owner_set: HashSet<String> = HashSet::new();
    let mut conflicts: Vec<String> = Vec::new();
    let mut conflict_set: HashSet<String> = HashSet::new();
    let mut chapter_count = 0usize;

    let catalog = decode_fields(proto, &CATALOG_SCHEMA)?;
    for &event_raw in repeated_field(&catalog, 1) {
        let event = decode_fields(event_raw, &EVENT_SCHEMA)?;
        let event_id = string_field(&event, 1)?;
        let event_type = int_field(&event, 2);
        let Some(marathon_raw) = bytes_field(&event, 14) else {
            continue;
        };
        let start_value = int_field(&event, 4);
        let starts_at = millis_timestamp(start_value)?;
        let event_ends_at = millis_timestamp(int_field(&event, 5))?;
        let marathon = decode_fields(marathon_raw, &MARATHON_SCHEMA)?;
        let event_identity_valid = valid_id(event_id);
        let eligible = event_identity_valid
            && matches!(event_type, 1 | 2)
            && start_value > 0
            && starts_at.get() < event_ends_at.get()
            && int_field(&marathon, 5) != 1;
        let mut previous_end = starts_at;

        for &chapter_raw in repeated_field(&marathon, 4) {
            chapter_count += 1;
            if chapter_count > MAX_CHAPTERS {
                return Err(ProtoError::CatalogLimit);
            }
            let chapter = decode_fields(chapter_raw, &CHAPTER_SCHEMA)?;
            let chapter_id = string_field(&chapter, 1)?;
            let chapter_identity_valid = valid_id(chapter_id);
            if chapter_identity_valid {
                record_chapter_owner(
                    chapter_id,
                    event_id,
                    event_identity_valid,
                    &mut owner_set,
                    &mut owner_order,
                    &mut conflict_set,
                    &mut conflicts,
                );
            }
            if !eligible {
                continue;
            }
            let ends_at = millis_timestamp(int_field(&chapter, 4))?;
            let chapter_reveal = int_field(&chapter, 15);
            let reveal_value = if chapter_reveal != 0 {
                chapter_reveal
            } else {
                int_field(&marathon, 3)
            };
            let reveals_at = millis_timestamp(reveal_value)?;
            if !chapter_identity_valid
                || previous_end.get() >= ends_at.get()
                || ends_at.get() > event_ends_at.get()
                || reveals_at.get() < ends_at.get()
            {
                return Err(ProtoError::ChapterContract);
            }
            chapters.push(WireChapter {
                event_id: event_id.to_owned(),
                chapter_id: chapter_id.to_owned(),
                event_type: if event_type == 1 {
                    "normal".to_owned()
                } else {
                    "relay".to_owned()
                },
                starts_at: previous_end,
                ends_at,
                event_ends_at,
                reveals_at,
            });
            previous_end = ends_at;
        }
    }

    chapters.retain(|chapter| !conflict_set.contains(&chapter.chapter_id));
    let bindings = owner_order
        .into_iter()
        .filter(|(chapter_id, _)| !conflict_set.contains(chapter_id))
        .map(|(chapter_id, event_id)| WireBinding {
            event_id,
            chapter_id,
        })
        .collect();
    Ok(CatalogSnapshot {
        chapters,
        bindings,
        conflicts,
    })
}

fn record_chapter_owner(
    chapter_id: &str,
    event_id: &str,
    event_identity_valid: bool,
    owner_set: &mut HashSet<String>,
    owner_order: &mut Vec<(String, String)>,
    conflict_set: &mut HashSet<String>,
    conflicts: &mut Vec<String>,
) {
    if !event_identity_valid || owner_set.contains(chapter_id) {
        if conflict_set.insert(chapter_id.to_owned()) {
            conflicts.push(chapter_id.to_owned());
        }
        return;
    }
    owner_set.insert(chapter_id.to_owned());
    owner_order.push((chapter_id.to_owned(), event_id.to_owned()));
}

pub fn parse_grade_rows(proto: &[u8]) -> Result<Vec<WireRank>, ProtoError> {
    let grade = decode_fields(proto, &GRADE_SCHEMA)?;
    let result_raw = bytes_field(&grade, 1).ok_or(ProtoError::GradeResult)?;
    let ranking = decode_fields(result_raw, &RANKING_SCHEMA)?;
    let mut rows = Vec::new();
    for &rank_raw in repeated_field(&ranking, 4) {
        let info = decode_fields(rank_raw, &CUTOFF_SCHEMA)?;
        let rank_u64 = int_field(&info, 1);
        let score_u64 = int_field(&info, 2);
        let rank = i32::try_from(rank_u64).map_err(|_| ProtoError::GradeRange)?;
        if rank < 1 || score_u64 > i64::MAX.cast_unsigned() {
            return Err(ProtoError::GradeRange);
        }
        rows.push(WireRank {
            rank,
            score: Some(Score(score_u64.cast_signed())),
        });
    }
    Ok(rows)
}

pub fn validate_grade_rows(rows: &mut [WireRank]) -> Result<(), ProtoError> {
    if rows.is_empty() || rows.len() > MAX_GRADES {
        return Err(ProtoError::GradeCutoffs);
    }
    rows.sort_by_key(|row| row.rank);
    for pair in rows.windows(2) {
        let left_score = pair[0].score.ok_or(ProtoError::GradeCutoffs)?.0;
        let right_score = pair[1].score.ok_or(ProtoError::GradeCutoffs)?.0;
        if pair[0].rank == pair[1].rank || left_score < right_score {
            return Err(ProtoError::GradeCutoffs);
        }
    }
    Ok(())
}

pub fn parse_login(proto: &[u8]) -> Result<Zeroizing<String>, ProtoError> {
    let login = decode_fields(proto, &LOGIN_SCHEMA)?;
    let token = string_field(&login, 1)?;
    if !valid_printable(token, 8192) || int_field(&login, 2) != 0 {
        return Err(ProtoError::Authentication);
    }
    Ok(Zeroizing::new(token.to_owned()))
}

pub fn parse_master(proto: &[u8]) -> Result<Zeroizing<String>, ProtoError> {
    let master_fields = decode_fields(proto, &MASTER_SCHEMA)?;
    let master = string_field(&master_fields, 1)?;
    if !valid_printable(master, 512) {
        return Err(ProtoError::Master);
    }
    Ok(Zeroizing::new(master.to_owned()))
}

pub fn grade_observation(
    started_ms: i64,
    completed_ms: i64,
    final_after: Timestamp,
) -> Result<(Timestamp, Timestamp, bool), ProtoError> {
    let started_at = timestamp_from_unix_ms(started_ms).ok_or(ProtoError::Timestamp)?;
    let observed_at = timestamp_from_unix_ms(completed_ms).ok_or(ProtoError::Timestamp)?;
    let is_final = started_at.get() >= final_after.get();
    Ok((started_at, observed_at, is_final))
}

#[cfg(test)]
pub(super) mod tests;
