use std::borrow::Cow;

use icu_normalizer::ComposingNormalizerBorrowed;
use time::{Date, Duration, UtcOffset};

use super::{Card, InvalidCard, Item, ItemError, RenderError, Status, Template};
use crate::Photo;
use crate::draw::unicode::{is_decimal_digit, is_format, is_letter};

pub const DAYS_PER_WEEK: usize = 7;
const MAX_NAME_RUNES: usize = 40;
const MAX_TITLE_RUNES: usize = 120;
const MAX_ORBIT_TITLE_RUNES: usize = 1000;
const MAX_WITH_RUNES: usize = 30;
const MAX_PLACE_RUNES: usize = 60;
const MAX_NOTE_RUNES: usize = 80;
const MAX_TAG_RUNES: usize = 20;
const MAX_WITH_SHOWN: usize = 6;
const MAX_TAGS_SHOWN: usize = 3;
pub const MAX_SLOTS_PER_DAY: usize = 5;
const MAX_FOLD_DAYS: i64 = 2;
const OTHERS_MARKER: &str = "그 외 참가자";
pub const NO_TIME: i32 = 30 * 60;

pub const DOW_EN: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
pub const DOW_KO: [&str; 7] = ["일", "월", "화", "수", "목", "금", "토"];

pub fn weekday(d: Date) -> usize {
    usize::from(d.weekday().number_days_from_sunday())
}

pub struct View<'c> {
    pub name: String,
    pub period: String,
    pub updated: String,
    pub days: Vec<Day>,
    pub photo: Option<&'c Photo>,
}

#[derive(Clone, Debug)]
pub struct Day {
    pub date: Date,
    pub slots: Vec<Slot>,
}

impl Day {
    pub fn off(&self) -> bool {
        self.slots.len() == 1 && self.slots[0].status == Status::Off
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub start: String,
    pub minutes: i32,
    pub status: Status,
    pub main: String,
    pub sub: String,
    pub tags: Vec<String>,
    pub more: i32,
    pub highlight: bool,
    pub from: String,
}

impl Slot {
    pub fn titled(main: &str, status: Status) -> Self {
        Self {
            start: String::new(),
            minutes: NO_TIME,
            status,
            main: main.to_owned(),
            sub: String::new(),
            tags: Vec::new(),
            more: 0,
            highlight: false,
            from: String::new(),
        }
    }
}

pub fn prepare<'c>(
    card: &'c Card,
    drawable: &dyn Fn(char) -> bool,
) -> Result<View<'c>, RenderError> {
    let mut v = prepare_week(card, drawable, Template::Classic)?;
    for d in &mut v.days {
        d.slots = cap_slots(std::mem::take(&mut d.slots), MAX_SLOTS_PER_DAY);
    }
    Ok(v)
}

const fn invalid(reason: InvalidCard) -> RenderError {
    RenderError::InvalidCard(reason)
}

pub fn prepare_week<'c>(
    card: &'c Card,
    drawable: &dyn Fn(char) -> bool,
    template: Template,
) -> Result<View<'c>, RenderError> {
    let (start, end) = (card.week_start, card.week_end);
    validate_week(card)?;
    let day_count = match template {
        Template::Orbit => usize::try_from((end - start).whole_days() + 1).unwrap_or(DAYS_PER_WEEK),
        Template::Classic => DAYS_PER_WEEK,
    };
    let mut days: Vec<Day> = (0..day_count)
        .map(|i| Day {
            date: start
                .checked_add(Duration::days(i64::try_from(i).unwrap_or(0)))
                .unwrap_or(start),
            slots: Vec::new(),
        })
        .collect();
    let mut from_post = [false; DAYS_PER_WEEK];
    for (i, it) in card.items.iter().enumerate() {
        let Some(edge) = card_day(it, start, end) else {
            continue;
        };
        let mut s = to_slot(it, drawable, template).map_err(|e| match e {
            SlotError::Budget => RenderError::Budget,
            SlotError::Item(source) => invalid(InvalidCard::Item {
                number: i + 1,
                source,
            }),
        })?;
        if it.day != edge {
            s.start = format!("{} {}", DOW_KO[weekday(it.day)], s.start);
            s.minutes += i32::try_from((it.day - edge).whole_minutes()).unwrap_or(0);
        }
        let idx = usize::try_from((edge - start).whole_days()).unwrap_or(0);
        days[idx].slots.push(s);
        from_post[idx] = from_post[idx] || it.from_post && it.status != Status::Cancelled;
    }
    for (i, d) in days.iter_mut().enumerate() {
        let mut slots = std::mem::take(&mut d.slots);
        slots.sort_by_key(|s| s.minutes);
        d.slots = merge_off(slots, from_post[i]);
    }
    Ok(View {
        name: clean_text(&card.member_name, MAX_NAME_RUNES, drawable),
        period: format!("{} – {}", month_day(start), month_day(end)),
        updated: updated_label(card.extracted_at),
        days,
        photo: card.photo.as_ref().filter(|p| p.usable()),
    })
}

fn month_day(d: Date) -> String {
    format!("{:02}.{:02}", u8::from(d.month()), d.day())
}

fn updated_label(at: time::OffsetDateTime) -> String {
    let jst = UtcOffset::from_hms(9, 0, 0).unwrap_or(UtcOffset::UTC);
    let t = at.checked_to_offset(jst).unwrap_or(at);
    format!(
        "{:04}.{:02}.{:02} {:02}:{:02} 업데이트",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute()
    )
}

fn validate_week(card: &Card) -> Result<(), RenderError> {
    let (start, end) = (card.week_start, card.week_end);
    if start.checked_add(Duration::days(6)).is_none()
        || end < start
        || (end - start).whole_days() > 6
    {
        return Err(invalid(InvalidCard::Week { start, end }));
    }
    if card.items.len() > super::MAX_ITEMS {
        return Err(invalid(InvalidCard::TooManyItems(card.items.len())));
    }
    Ok(())
}

fn card_day(it: &Item, start: Date, end: Date) -> Option<Date> {
    let d = it.day;
    if d >= start && d <= end {
        return Some(d);
    }
    if !it.converted || it.start.is_empty() || it.status == Status::Off {
        return None;
    }
    if d < start && (start - d).whole_days() <= MAX_FOLD_DAYS {
        return Some(start);
    }
    if d > end && (d - end).whole_days() <= MAX_FOLD_DAYS {
        return Some(end);
    }
    None
}

enum SlotError {
    Budget,
    Item(ItemError),
}

fn exceeds_orbit_budget(it: &Item) -> bool {
    let long = |limit: usize| move |s: &String| s.chars().nth(limit).is_some();
    it.with.len() > MAX_WITH_SHOWN
        || it.tags.len() > MAX_TAGS_SHOWN
        || it.with.iter().any(long(MAX_WITH_RUNES))
        || it.tags.iter().any(long(MAX_TAG_RUNES))
}

fn to_slot(
    it: &Item,
    drawable: &dyn Fn(char) -> bool,
    template: Template,
) -> Result<Slot, SlotError> {
    let (start, minutes) = clock_text(&it.start).map_err(SlotError::Item)?;
    clock_text(&it.end).map_err(SlotError::Item)?;
    let (prev, _) = clock_text(&it.prev_start)
        .map_err(|e| SlotError::Item(ItemError::PreviousStart(Box::new(e))))?;
    let orbit = template == Template::Orbit;
    let title_limit = if orbit {
        MAX_ORBIT_TITLE_RUNES
    } else {
        MAX_TITLE_RUNES
    };
    let mut s = Slot {
        start,
        minutes,
        main: clean_text(&it.title, title_limit, drawable),
        highlight: it.highlight,
        ..Slot::titled("", it.status)
    };
    if !prev.is_empty() && prev != s.start {
        s.from = prev;
    } else if let Some(moved) = it.moved_from.filter(|m| *m != it.day) {
        DOW_KO[weekday(moved)].clone_into(&mut s.from);
    }
    if s.main.is_empty() {
        let fill = if it.status == Status::Off {
            "휴방"
        } else {
            "제목 미정"
        };
        fill.clone_into(&mut s.main);
    }
    let (place_limit, note_limit) = if orbit {
        if exceeds_orbit_budget(it) {
            return Err(SlotError::Budget);
        }
        (MAX_ORBIT_TITLE_RUNES, MAX_ORBIT_TITLE_RUNES)
    } else {
        (MAX_PLACE_RUNES, MAX_NOTE_RUNES)
    };
    s.sub = subtitle(it, drawable, place_limit, note_limit);
    s.tags = shown_tags(&it.tags, &format!("{} {}", s.main, s.sub), drawable);
    Ok(s)
}

pub fn clock_text(v: &str) -> Result<(String, i32), ItemError> {
    if v.is_empty() {
        return Ok((String::new(), NO_TIME));
    }
    let bad = || ItemError::InvalidTime(v.to_owned());
    let (h, m) = v.split_once(':').ok_or_else(bad)?;
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if h.is_empty() || h.len() > 2 || m.len() != 2 || !digits(h) || !digits(m) {
        return Err(bad());
    }
    let hour: i32 = h.parse().map_err(|_| bad())?;
    let minute: i32 = m.parse().map_err(|_| bad())?;
    if hour > 29 || minute > 59 {
        return Err(bad());
    }
    Ok((format!("{hour:02}:{minute:02}"), hour * 60 + minute))
}

fn subtitle(
    it: &Item,
    drawable: &dyn Fn(char) -> bool,
    place_limit: usize,
    note_limit: usize,
) -> String {
    let mut parts = Vec::new();
    let w = with_phrase(&it.with, drawable);
    if !w.is_empty() {
        parts.push(w);
    }
    let p = clean_text(&it.place, place_limit, drawable);
    if !p.is_empty() {
        parts.push(p + "에서");
    }
    let n = clean_text(&it.note, note_limit, drawable);
    if !n.is_empty() {
        parts.push(n);
    }
    if parts.is_empty() {
        return String::new();
    }
    format!("({})", parts.join(" · "))
}

fn with_phrase(with: &[String], drawable: &dyn Fn(char) -> bool) -> String {
    let mut names: Vec<String> = with
        .iter()
        .map(|w| clean_text(w, MAX_WITH_RUNES, drawable))
        .filter(|n| !n.is_empty())
        .take(MAX_WITH_SHOWN + 1)
        .collect();
    let mut others = names.len() > 1 && names.last().is_some_and(|n| n == OTHERS_MARKER);
    if others {
        names.pop();
    }
    if names.len() > MAX_WITH_SHOWN {
        names.truncate(MAX_WITH_SHOWN);
        others = true;
    }
    let Some(last) = names.last() else {
        return String::new();
    };
    let joined = names.join(" · ");
    if others {
        return joined + " 등과 함께";
    }
    format!("{joined}{} 함께", with_particle(last))
}

fn last_word(name: &str) -> Vec<char> {
    let mut word = Vec::new();
    let mut in_word = false;
    for c in strip_roles(name).chars() {
        if !is_letter(c) && !is_decimal_digit(c) {
            in_word = false;
            continue;
        }
        if !in_word {
            word.clear();
        }
        word.push(c.to_lowercase().next().unwrap_or(c));
        in_word = true;
    }
    word
}

pub fn with_particle(name: &str) -> &'static str {
    let word = last_word(name);
    let last = word.last().copied().unwrap_or(' ');
    let tail: String = word.iter().collect();
    if ('가'..='힣').contains(&last) {
        return if (u32::from(last) - u32::from('가')) % 28 == 0 {
            "와"
        } else {
            "과"
        };
    }
    let consonant = "013678".contains(last)
        || "lmnr".contains(last)
        || tail.ends_with("ng")
        || tail.ends_with("ck")
        || word.len() > 2 && (tail.ends_with("me") || tail.ends_with("ne") || tail.ends_with("le"));
    if consonant { "과" } else { "와" }
}

fn strip_roles(name: &str) -> &str {
    let mut name = name.trim();
    loop {
        let Some(rest) = name.strip_suffix(')') else {
            return name;
        };
        match rest.rsplit_once('(') {
            Some((before, _)) if !before.trim().is_empty() => name = before.trim(),
            _ => return name,
        }
    }
}

fn shown_tags(tags: &[String], title: &str, drawable: &dyn Fn(char) -> bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = clean_text(t, MAX_TAG_RUNES, drawable);
        if t.is_empty() || title_states(title, &t) || out.contains(&t) {
            continue;
        }
        out.push(t);
        if out.len() == MAX_TAGS_SHOWN {
            break;
        }
    }
    out
}

const fn ascii_word(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

pub fn title_states(title: &str, tag: &str) -> bool {
    if tag.is_empty() {
        return false;
    }
    let (tb, gb) = (title.as_bytes(), tag.as_bytes());
    let mut from = 0;
    while let Some(i) = title[from..].find(tag) {
        let start = from + i;
        let end = start + gb.len();
        let joined_before = start > 0 && ascii_word(gb[0]) && ascii_word(tb[start - 1]);
        let joined_after = end < tb.len() && ascii_word(gb[gb.len() - 1]) && ascii_word(tb[end]);
        if !joined_before && !joined_after {
            return true;
        }
        from = start + title[start..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

pub fn same_text(left: &str, right: &str) -> bool {
    left == right || normalized_text(left, &|_| true) == normalized_text(right, &|_| true)
}

fn normalized_text(s: &str, drawable: &dyn Fn(char) -> bool) -> String {
    let normalized: Cow<'_, str> = ComposingNormalizerBorrowed::new_nfc().normalize(s);
    let mapped: String = normalized
        .chars()
        .filter_map(|c| {
            if c.is_control() {
                Some(' ')
            } else if is_format(c)
                || c == char::REPLACEMENT_CHARACTER
                || (!c.is_whitespace() && !drawable(c))
            {
                None
            } else {
                Some(c)
            }
        })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn clean_text(s: &str, max_runes: usize, drawable: &dyn Fn(char) -> bool) -> String {
    let limit = max_runes * 4 * 2;
    let s = if s.len() > limit {
        &s[..s.floor_char_boundary(limit)]
    } else {
        s
    };
    let joined = normalized_text(s, drawable);
    if joined.chars().count() <= max_runes {
        return joined;
    }
    let head: String = joined.chars().take(max_runes - 1).collect();
    format!("{}…", head.trim_end_matches(' '))
}

fn merge_off(slots: Vec<Slot>, from_post: bool) -> Vec<Slot> {
    let mut offs: Vec<Slot> = Vec::new();
    let mut rest: Vec<Slot> = Vec::new();
    let mut streaming = false;
    for s in &slots {
        match s.status {
            Status::Off => offs.push(s.clone()),
            Status::Planned | Status::Tentative => {
                rest.push(s.clone());
                streaming = true;
            }
            Status::Cancelled => rest.push(s.clone()),
        }
    }
    let marked = offs.iter().any(|s| s.highlight);
    let Some(first) = offs.first_mut() else {
        return rest;
    };
    first.highlight = marked;
    if streaming && from_post {
        return rest;
    }
    if rest.is_empty() {
        offs.truncate(1);
        return offs;
    }
    if streaming {
        offs.truncate(1);
        offs.extend(rest);
        return offs;
    }
    slots
}

pub fn cap_slots(mut slots: Vec<Slot>, limit: usize) -> Vec<Slot> {
    if slots.len() <= limit {
        return slots;
    }
    let tail = slots.split_off(limit - 1);
    let rest: i32 = tail.iter().map(|s| s.more.max(1)).sum();
    let marked = tail.iter().any(|s| s.highlight);
    slots.push(Slot {
        more: rest,
        highlight: marked,
        ..Slot::titled(&format!("외 {rest}건"), Status::Planned)
    });
    slots
}

pub fn fold_days(days: &[Day], limit: usize) -> Vec<Day> {
    days.iter()
        .map(|d| Day {
            date: d.date,
            slots: cap_slots(d.slots.clone(), limit),
        })
        .collect()
}

pub fn fit_folded<T>(days: &[Day], mut try_fit: impl FnMut(&[Day]) -> (T, bool)) -> (T, Vec<Day>) {
    let mut limit = days
        .iter()
        .map(|day| day.slots.len())
        .max()
        .unwrap_or(1)
        .clamp(1, MAX_SLOTS_PER_DAY);
    loop {
        let folded = fold_days(days, limit);
        let (r, ok) = try_fit(&folded);
        if ok || limit == 1 {
            return (r, folded);
        }
        limit -= 1;
    }
}
