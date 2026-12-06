use std::fmt;
use std::sync::LazyLock;

use hololive_shared::member::Member;
use regex::Regex;

use super::dates::parse_date;
use super::extracted::{ExtractedRow, TranslatedRow};
use super::prompt::short_ko;
use super::text::{clip, has_control, is_word, loose, lower_char, rune_count};
use super::zone::{MAX_ROW_HOUR, lookup_zone};
use crate::scheduleposter::{self as store, Row, RowStatus, Term};

#[cfg(test)]
mod tests;

pub(super) const MAX_ROW_ITEM_CHARS: usize = 200;
const MAX_ROW_TERMS: usize = 40;
const MAX_ROW_WARNINGS: usize = 40;
use super::requests::TERM_BASES;
const OFF_TITLE: &str = "휴방";

static ROW_CLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([012]?[0-9]):([0-5][0-9])$").expect("clock compiles"));
static JAPANESE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x{3040}-\x{30ff}\x{3400}-\x{9fff}々]").expect("japanese compiles")
});
static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Nd}+").expect("digits compile"));
static NAME_SPLITTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("[\t\n\x0c\r ★!+]+").expect("splitter compiles"));

#[derive(Debug)]
pub(super) enum CheckError {
    Invalid(String),
    Rows {
        context: &'static str,
        source: store::Error,
    },
    Zone {
        row: usize,
        label: String,
    },
}

impl CheckError {
    pub(super) const fn unsupported_zone(&self) -> bool {
        matches!(self, Self::Zone { .. })
    }
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(detail) => f.write_str(detail),
            Self::Rows { context, .. } => f.write_str(context),
            Self::Zone { row, label } => write!(f, "extracted row {row}: zone {:?}", clip(label)),
        }
    }
}

impl std::error::Error for CheckError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Invalid(_) => None,
            Self::Rows { source, .. } => Some(source),
            Self::Zone { .. } => Some(&super::zone::UnsupportedZone),
        }
    }
}

const fn invalid(detail: String) -> CheckError {
    CheckError::Invalid(detail)
}

pub(super) fn valid_clock(clock: &str) -> bool {
    ROW_CLOCK
        .captures(clock)
        .and_then(|captures| captures[1].parse::<i64>().ok())
        .is_some_and(|hour| hour <= MAX_ROW_HOUR)
}

fn extracted_record(index: usize, row: &ExtractedRow) -> Result<Row, CheckError> {
    let n = index + 1;
    let day = parse_date(&row.date).ok_or_else(|| {
        invalid(format!(
            "extracted row {n}: date {:?} is not YYYY-MM-DD",
            clip(&row.date)
        ))
    })?;
    for clock in [&row.start, &row.end].into_iter().flatten() {
        if !valid_clock(clock) {
            return Err(invalid(format!(
                "extracted row {n}: time {:?} is not HH:MM up to {MAX_ROW_HOUR}:59",
                clip(clock)
            )));
        }
    }
    let status = row.row_status().ok_or_else(|| {
        invalid(format!(
            "extracted row {n}: invalid status {:?}",
            clip(&row.status)
        ))
    })?;
    if row.text.trim().is_empty() {
        return Err(invalid(format!("extracted row {n}: text is empty")));
    }
    let bad_badge = |badge: &String| has_control(badge) || rune_count(badge) > MAX_ROW_ITEM_CHARS;
    if has_control(&row.text)
        || has_control(row.tz.as_deref().unwrap_or_default())
        || row.badges.iter().any(bad_badge)
    {
        return Err(invalid(format!(
            "extracted row {n}: text, tz, or badges has a control character or a badge over {MAX_ROW_ITEM_CHARS} characters"
        )));
    }
    let mut record = Row::new(day, status, row.text.clone());
    record.start = row.start.clone().unwrap_or_default();
    record.end = row.end.clone().unwrap_or_default();
    record.tz = row.tz.clone().unwrap_or_default();
    record.badges.clone_from(&row.badges);
    Ok(record)
}

pub(super) fn validate_extracted(rows: &[ExtractedRow]) -> Result<Vec<Row>, CheckError> {
    let records = rows
        .iter()
        .enumerate()
        .map(|(index, row)| extracted_record(index, row))
        .collect::<Result<Vec<_>, _>>()?;
    if records.is_empty() {
        return Ok(records);
    }
    let probe: Vec<Row> = records
        .iter()
        .map(|row| Row {
            title_ko: row.source_text.clone(),
            ..row.clone()
        })
        .collect();
    store::validate_rows(&probe).map_err(|source| CheckError::Rows {
        context: "check extracted rows",
        source,
    })?;
    for (index, record) in records.iter().enumerate() {
        if lookup_zone(&record.tz).is_err() {
            return Err(CheckError::Zone {
                row: index + 1,
                label: record.tz.clone(),
            });
        }
    }
    Ok(records)
}

fn bad_term(term: &super::extracted::TermOut) -> bool {
    !TERM_BASES.contains(&term.basis.as_str())
        || rune_count(&term.source) > MAX_ROW_ITEM_CHARS
        || rune_count(&term.ko) > MAX_ROW_ITEM_CHARS
}

fn check_translated(n: usize, row: &TranslatedRow) -> Result<(), CheckError> {
    if usize::try_from(row.index).ok() != Some(n) {
        return Err(invalid(format!(
            "translated row {n} has index {}",
            row.index
        )));
    }
    if row.title_ko.trim().is_empty() {
        return Err(invalid(format!("translated row {n}: title_ko is empty")));
    }
    let bad_item = |item: &String| item.trim().is_empty() || rune_count(item) > MAX_ROW_ITEM_CHARS;
    if row.with_ko.iter().chain(&row.tags_ko).any(bad_item) {
        return Err(invalid(format!(
            "translated row {n}: with_ko or tags_ko has an empty item or one over {MAX_ROW_ITEM_CHARS} characters"
        )));
    }
    if row.terms.len() > MAX_ROW_TERMS {
        return Err(invalid(format!(
            "translated row {n}: {} terms, more than {MAX_ROW_TERMS}",
            row.terms.len()
        )));
    }
    if row.terms.iter().any(bad_term) {
        return Err(invalid(format!(
            "translated row {n}: a term has an unknown basis or a text over {MAX_ROW_ITEM_CHARS} characters"
        )));
    }
    Ok(())
}

pub(super) fn validate_translated(count: usize, rows: &[TranslatedRow]) -> Result<(), CheckError> {
    if rows.len() != count {
        return Err(invalid(format!(
            "translated {} rows for {count} input rows",
            rows.len()
        )));
    }
    rows.iter()
        .enumerate()
        .try_for_each(|(index, row)| check_translated(index + 1, row))
}

pub(super) fn cap_warnings(mut warnings: Vec<String>) -> Vec<String> {
    if warnings.len() <= MAX_ROW_WARNINGS {
        return warnings;
    }
    let kept = MAX_ROW_WARNINGS - 1;
    let dropped = warnings.len() - kept;
    warnings.truncate(kept);
    warnings.push(format!("경고 {dropped}개 생략"));
    warnings
}

pub(super) fn warning(name: &str, detail: &str) -> String {
    if detail.is_empty() {
        return name.to_owned();
    }
    format!("{name}: {detail}")
}

pub(super) fn extract_warnings(
    row: &ExtractedRow,
    week_start: &str,
    week_end: &str,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let start = row.start.as_deref().unwrap_or_default();
    if row.date.as_str() < week_start || row.date.as_str() > week_end {
        warnings.push(warning("E1 날짜", &row.date));
    }
    if row.row_status() == Some(RowStatus::Off) && !start.is_empty() {
        warnings.push(warning("E3 휴방에 시각", start));
    }
    if !start.is_empty() && row.text.replace('：', ":").contains(start) {
        warnings.push(warning("E5 시각 중복", start));
    }
    warnings.extend(row.disagreements.iter().cloned());
    warnings
}

pub(super) struct RowChecker<'a> {
    owner: &'a Member,
    members: Vec<&'a Member>,
    full_to_short: Vec<(String, String)>,
}

impl<'a> RowChecker<'a> {
    pub(super) fn new(owner: &'a Member, named: &[&'a Member]) -> Self {
        let mut full_to_short: Vec<(String, String)> = Vec::new();
        for member in named {
            let (full, short) = (member.name_ko.clone(), short_ko(member).to_owned());
            if full == short
                || full == owner.name_ko
                || full_to_short.iter().any(|(f, _)| *f == full)
            {
                continue;
            }
            full_to_short.push((full, short));
        }
        Self {
            owner,
            members: named.to_vec(),
            full_to_short,
        }
    }

    pub(super) fn warnings(&self, src: &ExtractedRow, out: &TranslatedRow) -> Vec<String> {
        let (source, korean) = row_texts(src, out);
        let mut people = out.with_ko.clone();
        people.push(out.place_ko.clone());
        let mut warnings = Vec::new();
        if JAPANESE.is_match(&korean) || out.terms.iter().any(|term| JAPANESE.is_match(&term.ko)) {
            let name = if out.doubt_ko.is_empty() {
                "T2 일본어 잔존"
            } else {
                "T2 일본어 잔존 (doubt 있음)"
            };
            warnings.push(warning(name, &korean));
        }
        let missing = missing_digits(&source, &korean);
        if !missing.is_empty() {
            warnings.push(warning("T3 숫자", &missing.join(",")));
        }
        if title_has_marker(&out.title_ko) {
            warnings.push(warning("T4 제목에 표지", &out.title_ko));
        }
        warnings.extend(self.unlisted_people(&people, &source));
        self.owner_and_names(out, &people, &mut warnings);
        term_warnings(out, &source, &korean, &mut warnings);
        let off = src.row_status() == Some(RowStatus::Off);
        if off != (out.title_ko == OFF_TITLE) {
            let detail = format!("status={} title={}", src.status, out.title_ko);
            warnings.push(warning("T10 휴방 불일치", &detail));
        }
        warnings
    }

    fn owner_and_names(&self, out: &TranslatedRow, people: &[String], warnings: &mut Vec<String>) {
        let owner_short = short_ko(self.owner);
        if out
            .with_ko
            .iter()
            .any(|name| name == owner_short || *name == self.owner.name_ko)
        {
            warnings.push(warning("T5 주인이 with에", &out.with_ko.join(",")));
        }
        let full_names = people
            .iter()
            .filter(|person| !person.ends_with("공식 채널"))
            .flat_map(|person| {
                self.full_to_short
                    .iter()
                    .filter(move |(full, _)| person.contains(full.as_str()))
                    .map(move |_| warning("T6 전체 이름", person))
            });
        warnings.extend(full_names);
    }

    fn unlisted_people(&self, people: &[String], source: &str) -> Vec<String> {
        let low = loose(source);
        people
            .iter()
            .flat_map(|person| self.members.iter().map(move |member| (person, *member)))
            .filter(|(person, member)| {
                !std::ptr::eq(*member, self.owner) && starts_with_name(person, short_ko(member))
            })
            .filter(|(_, member)| !listed(member, &low))
            .map(|(person, _)| {
                warning(
                    "T12 이름표에 없는 표기로 정한 사람",
                    &format!("{person} ← {source}"),
                )
            })
            .collect()
    }
}

fn listed(member: &Member, low: &str) -> bool {
    member_forms(member).iter().any(|form| {
        let form = loose(form);
        !form.is_empty() && low.contains(&form)
    })
}

fn term_warnings(out: &TranslatedRow, source: &str, korean: &str, warnings: &mut Vec<String>) {
    for term in &out.terms {
        if !source.contains(&term.source) {
            warnings.push(warning("T8 terms 원문 불일치", &term.source));
        }
        if !korean.contains(&term.ko) {
            warnings.push(warning("T8 terms 표기 미사용", &term.ko));
        }
    }
}

pub(super) fn row_texts(src: &ExtractedRow, out: &TranslatedRow) -> (String, String) {
    let source = std::iter::once(&src.text)
        .chain(&src.updates)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    let korean = std::iter::once(&out.title_ko)
        .chain(&out.with_ko)
        .chain(std::iter::once(&out.place_ko))
        .chain(&out.tags_ko)
        .chain(std::iter::once(&out.note_ko))
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    (source, korean)
}

pub(super) fn verified_terms(src: &ExtractedRow, out: &TranslatedRow) -> Vec<Term> {
    let (source, korean) = row_texts(src, out);
    out.terms
        .iter()
        .filter(|term| source.contains(&term.source) && korean.contains(&term.ko))
        .map(super::extracted::TermOut::term)
        .collect()
}

fn member_forms(member: &Member) -> Vec<String> {
    let mut forms = vec![
        member.name_ja.clone(),
        member.name_ko.clone(),
        short_ko(member).to_owned(),
    ];
    forms.extend(member.aliases.ja.iter().cloned());
    forms.extend(member.aliases.ko.iter().cloned());
    forms.extend(
        NAME_SPLITTER
            .split(&member.name)
            .filter(|token| rune_count(token) >= 3)
            .map(str::to_owned),
    );
    let ja: Vec<char> = loose(&member.name_ja).chars().collect();
    forms.extend((2..ja.len()).map(|k| ja[..k].iter().collect::<String>()));
    forms.extend((1..ja.len().saturating_sub(1)).map(|k| ja[k..].iter().collect::<String>()));
    forms
}

fn starts_with_name(text: &str, name: &str) -> bool {
    text.strip_prefix(name)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' ') || rest.starts_with('('))
}

fn digit_runs(text: &str) -> Vec<String> {
    let mut folded = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '０'..='９' => folded.push(char::from(
                b'0' + u8::try_from(u32::from(c) - u32::from('０')).unwrap_or_default(),
            )),
            '①'..='⑳' => folded.push_str(&(u32::from(c) - u32::from('①') + 1).to_string()),
            _ => folded.push(c),
        }
    }
    DIGITS
        .find_iter(&folded)
        .map(|m| m.as_str().to_owned())
        .collect()
}

fn missing_digits(source: &str, korean: &str) -> Vec<String> {
    let present = digit_runs(korean).concat();
    digit_runs(source)
        .into_iter()
        .filter(|run| !present.contains(run.as_str()))
        .collect()
}

fn word_rune(c: char) -> bool {
    c == '_' || is_word(c)
}

fn title_has_marker(title: &str) -> bool {
    if title.contains('@') {
        return true;
    }
    let runes: Vec<char> = title.chars().map(lower_char).collect();
    [("with", true), ("w/", false), ("ch.", false)]
        .iter()
        .any(|(text, ends_word)| marker_at(&runes, &text.chars().collect::<Vec<_>>(), *ends_word))
}

fn marker_at(runes: &[char], needle: &[char], ends_word: bool) -> bool {
    (0..=runes.len().saturating_sub(needle.len()))
        .filter(|&i| i + needle.len() <= runes.len())
        .any(|i| {
            let end = i + needle.len();
            runes[i..end] == *needle
                && (i == 0 || !word_rune(runes[i - 1]))
                && (!ends_word || end == runes.len() || !word_rune(runes[end]))
        })
}
