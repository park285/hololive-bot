use std::collections::HashSet;

use hololive_render_schedule::same_text;
use time::macros::offset;
use time::{Date, Duration, OffsetDateTime, UtcOffset};

use super::error::Error;
use super::types::{
    Change, ChangeKind, MatchResult, Post, PublishedSchedule, Row, RowStatus, Slot, Step,
};

pub const MAX_POST_CHARS: usize = 4000;
pub const MAX_CHANGE_ITEMS: i32 = 20;
pub const MAX_CHANGE_TEXT_CHARS: usize = 500;
pub const ATTACHED_PHOTO_HEAD: &str = "\n\nAttached photo: ";

pub(super) const MAX_ROW_TEXT_CHARS: usize = 1000;
pub(super) const MAX_ROW_TZ_CHARS: usize = 40;
pub(super) const MAX_ROW_LIST_ITEMS: usize = 40;
const MAX_SLOT: i32 = 100;
const MAX_CHANGE_REASON_CHARS: usize = 40;
const OFF_TITLE_KO: &str = "휴방";
const STREAM_TITLE_KO: &str = "방송";

pub const OFFICIAL_POST_HEAD: &str =
    "Post by the hololive official schedule about a stream this streamer joins: ";
pub const WEEKLY_POST_HEAD: &str = "주간 일정표 합방 · ";
pub const WEEKLY_POST_MIN: i64 = 1 << 62;
const WATCH_URL_HEAD: &str = "https://www.youtube.com/watch?v=";
const X_URL_HEAD: &str = "https://x.com/i/status/";
pub const JST: UtcOffset = offset!(+9);

pub fn watch_url(video_id: &str) -> Option<String> {
    let valid = video_id.len() == 11
        && video_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    valid.then(|| format!("{WATCH_URL_HEAD}{video_id}"))
}

pub fn post_url(post_id: i64, body: &str) -> String {
    if post_id >= WEEKLY_POST_MIN
        && let Some(url) = body
            .strip_prefix(WEEKLY_POST_HEAD)
            .and_then(|rest| rest.lines().next())
        && weekly_source_url(url)
    {
        return url.to_owned();
    }
    body.strip_prefix(OFFICIAL_POST_HEAD)
        .and_then(|rest| rest.lines().next())
        .and_then(|url| url.strip_prefix(WATCH_URL_HEAD))
        .and_then(watch_url)
        .unwrap_or_else(|| format!("{X_URL_HEAD}{post_id}"))
}

pub fn weekly_source_url(url: &str) -> bool {
    url.strip_prefix(X_URL_HEAD).is_some_and(|id| {
        id.parse::<i64>()
            .is_ok_and(|value| value > 0 && value.to_string() == id)
    }) || url
        .strip_prefix(WATCH_URL_HEAD)
        .and_then(watch_url)
        .is_some()
}

pub fn split_attached_photo(body: &str) -> (String, String) {
    let Some(index) = body.rfind(ATTACHED_PHOTO_HEAD) else {
        return (body.to_owned(), String::new());
    };
    let (before, after) = (&body[..index], &body[index + ATTACHED_PHOTO_HEAD.len()..]);
    let (line, rest) = after
        .split_once('\n')
        .map_or((after, None), |(line, rest)| (line, Some(rest)));
    let photo = line.trim();
    if photo.is_empty() || photo.contains([' ', '\t', '\r']) {
        return (body.to_owned(), String::new());
    }
    match rest.map(|rest| rest.trim_prefix('\n')) {
        None | Some("") => (before.to_owned(), photo.to_owned()),
        Some(rest) => (format!("{before}\n\n{rest}"), photo.to_owned()),
    }
}

fn clock(start: &str) -> Option<(i64, &str)> {
    let (hour, minute) = start.split_once(':')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let hour_ok = match hour.as_bytes() {
        [_] => digits(hour),
        [first, _] => digits(hour) && *first <= b'2',
        _ => false,
    };
    let minute_ok = minute.len() == 2 && digits(minute) && minute.as_bytes()[0] <= b'5';
    (hour_ok && minute_ok).then(|| (hour.parse().unwrap_or_default(), minute))
}

pub(super) fn valid_clock(start: &str) -> bool {
    clock(start).is_some()
}

pub fn normalize_day_time(day: Date, start: &str) -> (Date, String) {
    let Some((hour, minute)) = clock(start) else {
        return (day, start.to_owned());
    };
    let Some(rolled) = day.checked_add(Duration::days(hour / 24)) else {
        return (day, start.to_owned());
    };
    (rolled, format!("{:02}:{minute}", hour % 24))
}

impl Row {
    pub fn jst_start(&self) -> Option<OffsetDateTime> {
        let (day, start) = normalize_day_time(self.day, &self.start);
        let (hour, minute) = start.split_once(':')?;
        Some(
            day.with_hms(hour.parse().ok()?, minute.parse().ok()?, 0)
                .ok()?
                .assume_offset(JST),
        )
    }
}

fn same_day_time(a: (Date, &str), b: (Date, &str)) -> bool {
    normalize_day_time(a.0, a.1) == normalize_day_time(b.0, b.1)
}

pub fn apply_changes(rows: &[Row], changes: &[Change]) -> Vec<Slot> {
    let mut slots: Vec<Slot> = rows.iter().map(original_slot).collect();
    let mut ordered: Vec<&Change> = changes.iter().collect();
    ordered.sort_by_key(|change| (change.posted_at, change.post_id, change.item));
    for change in ordered {
        if change.kind == ChangeKind::Same {
            if let Some(slot) = slots.iter_mut().find(|slot| change.targets(slot)) {
                slot.set_values(change);
            }
        } else if !change.kind.applied() {
        } else if let Some(slot) = change.new_slot() {
            slots.push(slot);
        } else if let Some(slot) = slots.iter_mut().find(|slot| change.targets(slot)) {
            slot.apply(change);
        }
    }
    for (index, slot) in slots.iter_mut().enumerate() {
        slot.number = i32::try_from(index + 1).unwrap_or(i32::MAX);
        slot.time_changed = slot.added_post_id == 0
            && slot.orig_day.is_some_and(|orig| {
                !same_day_time((slot.row.day, &slot.row.start), (orig, &slot.orig_start))
            });
    }
    slots
}

fn original_slot(row: &Row) -> Slot {
    Slot {
        row: row.clone(),
        number: 0,
        added_post_id: 0,
        added_item: 0,
        orig_day: Some(row.day),
        orig_start: row.start.clone(),
        moved_to: None,
        time_changed: false,
        steps: Vec::new(),
    }
}

impl MatchResult {
    pub fn resolve_content_changes(&mut self, rows: &[Row], prior: &[Change]) {
        let mut slots = None;
        for change in &mut self.changes {
            if change.kind != ChangeKind::ContentChanged {
                continue;
            }
            let current = slots.get_or_insert_with(|| apply_changes(rows, prior));
            if current
                .iter()
                .any(|slot| change.targets(slot) && change.matches_korean(&slot.row))
            {
                change.kind = ChangeKind::Same;
                change.title_ko.clear();
                change.with_ko.clear();
                change.place_ko.clear();
                change.tags_ko.clear();
                change.note_ko.clear();
            } else {
                change.day = None;
                change.start = None;
                change.status = None;
            }
        }
    }

    pub(super) fn should_notify(&self, schedule: &PublishedSchedule, post: &Post) -> bool {
        let mut slots = None;
        self.changes.iter().any(|change| {
            if !change.kind.applied() {
                return false;
            }
            if change.kind != ChangeKind::ContentChanged {
                return true;
            }
            let current = slots.get_or_insert_with(|| {
                let prior: Vec<Change> = schedule
                    .changes
                    .iter()
                    .filter(|prior| {
                        let posted = prior.posted_at.unwrap_or(OffsetDateTime::UNIX_EPOCH);
                        (posted, prior.post_id) < (post.posted_at, post.id)
                    })
                    .cloned()
                    .collect();
                apply_changes(&schedule.rows, &prior)
            });
            !current
                .iter()
                .any(|slot| change.targets(slot) && change.matches_core_korean(&slot.row))
        })
    }
}

fn same_list(left: &[String], right: &[String]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut matched = vec![false; right.len()];
    left.iter().all(|item| {
        right
            .iter()
            .enumerate()
            .find(|(idx, candidate)| !matched[*idx] && same_text(item, candidate))
            .is_some_and(|(idx, _)| {
                matched[idx] = true;
                true
            })
    })
}

impl Change {
    fn matches_core_korean(&self, row: &Row) -> bool {
        same_text(&self.title_ko, &row.title_ko)
            && same_list(&self.with_ko, &row.with_ko)
            && same_text(&self.place_ko, &row.place_ko)
            && same_list(&self.tags_ko, &row.tags_ko)
    }

    fn matches_korean(&self, row: &Row) -> bool {
        self.matches_core_korean(row) && same_text(&self.note_ko, &row.note_ko)
    }

    pub const fn targets(&self, slot: &Slot) -> bool {
        if self.slot > 0 {
            return slot.added_post_id == 0 && slot.row.ordinal == self.slot;
        }
        self.target_post_id > 0
            && slot.added_post_id == self.target_post_id
            && slot.added_item == self.target_item
    }

    fn adds_slot(&self) -> bool {
        self.kind == ChangeKind::Added && self.slot == 0 && self.target_post_id == 0
    }

    fn new_slot(&self) -> Option<Slot> {
        if !self.adds_slot() {
            return None;
        }
        let mut row = Row::new(self.day?, self.status?, self.text.clone());
        row.start = self.start.clone().unwrap_or_default();
        let mut slot = Slot {
            row,
            number: 0,
            added_post_id: self.post_id,
            added_item: self.item,
            orig_day: None,
            orig_start: String::new(),
            moved_to: None,
            time_changed: false,
            steps: vec![Step {
                change: self.clone(),
                prev_day: None,
                prev_start: String::new(),
            }],
        };
        slot.set_korean(self);
        Some(slot)
    }

    pub(super) const fn sets_korean(&self) -> bool {
        !self.title_ko.is_empty() || matches!(self.kind, ChangeKind::Off | ChangeKind::Added)
    }

    const fn korean(&self) -> bool {
        !self.title_ko.is_empty()
            || !self.with_ko.is_empty()
            || !self.place_ko.is_empty()
            || !self.tags_ko.is_empty()
            || !self.note_ko.is_empty()
    }

    const fn translated(&self) -> bool {
        self.korean()
            || !self.terms.is_empty()
            || !self.doubt_ko.is_empty()
            || !self.warnings.is_empty()
    }

    const fn carries_values(&self) -> bool {
        self.day.is_some() || self.start.is_some() || self.status.is_some()
    }
}

impl Slot {
    fn apply(&mut self, change: &Change) {
        self.steps.push(Step {
            change: change.clone(),
            prev_day: Some(self.row.day),
            prev_start: self.row.start.clone(),
        });
        self.set_korean(change);
        if change.kind == ChangeKind::MovedOut {
            self.row.status = RowStatus::Cancelled;
            self.moved_to = change.day;
            return;
        }
        self.set_values(change);
    }

    fn set_values(&mut self, change: &Change) {
        if let Some(day) = change.day {
            self.row.day = day;
            self.moved_to = None;
        }
        if let Some(status) = change.status {
            self.row.status = status;
            self.moved_to = None;
        }
        if let Some(start) = &change.start
            && *start != self.row.start
        {
            self.row.start.clone_from(start);
            self.row.end.clear();
        }
    }

    fn set_korean(&mut self, change: &Change) {
        if !change.sets_korean() {
            return;
        }
        let row = &mut self.row;
        row.edited_at = change.edited_at;
        if !change.title_ko.is_empty() {
            row.title_ko.clone_from(&change.title_ko);
            row.with_ko.clone_from(&change.with_ko);
            row.place_ko.clone_from(&change.place_ko);
            row.tags_ko.clone_from(&change.tags_ko);
            row.note_ko.clone_from(&change.note_ko);
            return;
        }
        if change.kind == ChangeKind::Off {
            OFF_TITLE_KO
        } else {
            STREAM_TITLE_KO
        }
        .clone_into(&mut row.title_ko);
        row.with_ko.clear();
        row.place_ko.clear();
        row.tags_ko.clear();
        row.note_ko.clear();
    }

    pub(super) fn korean_step(&self) -> Option<&Change> {
        self.steps
            .iter()
            .rev()
            .map(|step| &step.change)
            .find(|change| change.sets_korean())
    }
}

pub fn validate_changes(changes: &[Change]) -> Result<(), Error> {
    let mut seen = HashSet::with_capacity(changes.len());
    for (index, change) in changes.iter().enumerate() {
        let number = index + 1;
        change.validate().map_err(|detail| {
            Error::Invalid(format!(
                "validate schedule poster changes: change {number}: {detail}"
            ))
        })?;
        if !seen.insert((change.post_id, change.item)) {
            return Err(Error::Invalid(format!(
                "validate schedule poster changes: change {number}: duplicate item {} of post {}",
                change.item, change.post_id
            )));
        }
    }
    Ok(())
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

pub(super) fn storable<'a>(texts: impl IntoIterator<Item = &'a str>) -> bool {
    texts.into_iter().all(|text| !text.contains('\0'))
}

impl Change {
    fn validate(&self) -> Result<(), String> {
        self.validate_identity()?;
        self.validate_target()?;
        self.validate_shape()?;
        self.validate_format()?;
        for (name, value, max) in [
            ("source_text", &self.text, MAX_CHANGE_TEXT_CHARS),
            ("title_ko", &self.title_ko, MAX_ROW_TEXT_CHARS),
            ("place_ko", &self.place_ko, MAX_ROW_TEXT_CHARS),
            ("note_ko", &self.note_ko, MAX_ROW_TEXT_CHARS),
            ("doubt_ko", &self.doubt_ko, MAX_ROW_TEXT_CHARS),
        ] {
            let count = chars(value);
            if count > max {
                return Err(format!(
                    "{name} must be at most {max} characters, got {count}"
                ));
            }
        }
        for list in [&self.with_ko, &self.tags_ko, &self.warnings] {
            if list.len() > MAX_ROW_LIST_ITEMS {
                return Err(format!(
                    "list must have at most {MAX_ROW_LIST_ITEMS} items, got {}",
                    list.len()
                ));
            }
        }
        if !self.storable() {
            return Err("text must be valid UTF-8 without NUL".to_owned());
        }
        Ok(())
    }

    fn validate_identity(&self) -> Result<(), String> {
        if self.post_id <= 0 {
            return Err(format!("post id must be positive, got {}", self.post_id));
        }
        if !(1..=MAX_CHANGE_ITEMS).contains(&self.item) {
            return Err(format!(
                "item must be 1..{MAX_CHANGE_ITEMS}, got {}",
                self.item
            ));
        }
        if (self.kind == ChangeKind::Rejected) == self.reason.is_empty() {
            return Err("reason must be set exactly for rejected changes".to_owned());
        }
        if chars(&self.reason) > MAX_CHANGE_REASON_CHARS {
            return Err(format!(
                "reason must be at most {MAX_CHANGE_REASON_CHARS} characters"
            ));
        }
        Ok(())
    }

    fn validate_target(&self) -> Result<(), String> {
        if !(0..=MAX_SLOT).contains(&self.slot) {
            return Err(format!("slot must be 1..{MAX_SLOT}, got {}", self.slot));
        }
        if self.target_post_id < 0 || (self.target_post_id == 0) != (self.target_item == 0) {
            return Err("target post and item must be set together".to_owned());
        }
        if !(0..=MAX_CHANGE_ITEMS).contains(&self.target_item) {
            return Err(format!(
                "target item must be 1..{MAX_CHANGE_ITEMS}, got {}",
                self.target_item
            ));
        }
        if self.slot != 0 && self.target_post_id != 0 {
            return Err("slot and target post cannot both be set".to_owned());
        }
        if self.kind.applied()
            && self.kind != ChangeKind::Added
            && self.slot == 0
            && self.target_post_id == 0
        {
            return Err(format!("{} change needs a target", self.kind));
        }
        Ok(())
    }

    fn validate_shape(&self) -> Result<(), String> {
        let rejected_carries = self.target_post_id != 0
            || !self.text.is_empty()
            || self.translated()
            || self.carries_values();
        if self.kind == ChangeKind::Rejected && rejected_carries {
            return Err("rejected change can carry only reason and slot".to_owned());
        }
        if self.kind == ChangeKind::Same && self.korean() {
            return Err("same change cannot carry korean fields".to_owned());
        }
        if matches!(self.kind, ChangeKind::Moved | ChangeKind::MovedOut) && self.day.is_none() {
            return Err(format!("{} change needs a day", self.kind));
        }
        if self.adds_slot() && (self.day.is_none() || self.start.is_none() || self.status.is_none())
        {
            return Err("new slot needs day, time and status".to_owned());
        }
        Ok(())
    }

    fn validate_format(&self) -> Result<(), String> {
        if let Some(day) = self.day
            && !(1..=9999).contains(&day.year())
        {
            return Err(format!("day \"{day}\" must be a date in years 1..9999"));
        }
        if let Some(start) = &self.start
            && !start.is_empty()
            && !valid_clock(start)
        {
            return Err("time is not H:MM or HH:MM up to 29:59".to_owned());
        }
        Ok(())
    }

    fn storable(&self) -> bool {
        let lists = [&self.with_ko, &self.tags_ko, &self.warnings];
        storable(
            [
                self.reason.as_str(),
                &self.text,
                &self.title_ko,
                &self.place_ko,
                &self.note_ko,
                &self.doubt_ko,
            ]
            .into_iter()
            .chain(self.start.as_deref())
            .chain(lists.into_iter().flatten().map(String::as_str))
            .chain(
                self.terms
                    .iter()
                    .flat_map(|term| [term.source.as_str(), &term.ko, &term.basis]),
            ),
        )
    }
}
