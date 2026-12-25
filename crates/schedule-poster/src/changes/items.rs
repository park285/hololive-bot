use hololive_api_shared::scheduleposter::{
    Change, ChangeKind, MAX_CHANGE_TEXT_CHARS, MAX_ROWS, Post, Row, RowStatus, Slot, apply_changes,
    normalize_day_time,
};
use time::Date;

use super::super::check::valid_clock;
use super::super::dates::{jst_clock, parse_date, posted_date};
use super::super::extracted::MatchItem;
use super::super::prompt::forges_marker;
use super::super::text::{drop_spaces, loose, lower_char, nfkc, rune_count};
use super::own_words;
use super::translate::slot_line;

const MAX_MATCH_ZONE_CHARS: usize = 40;
const MOMENT_KINDS: [ChangeKind; 4] = [
    ChangeKind::Added,
    ChangeKind::Moved,
    ChangeKind::Confirmed,
    ChangeKind::TimeChanged,
];
pub(super) const REJECT_FORMAT: &str = "format";
const REJECT_FOREIGN_ZONE: &str = "foreign_zone";
const REJECT_EVIDENCE: &str = "evidence";
const REJECT_TEXT_MARKER: &str = "text_marker";
const REJECT_NO_SUCH_ROW: &str = "no_such_row";
const REJECT_DATE_RANGE: &str = "date_range";
const REJECT_PAST_TIME: &str = "past_time";
const REJECT_SLOT_LIMIT: &str = "slot_limit";
const REJECT_DUPLICATE_ROW: &str = "duplicate_row";
const REJECT_TIME_COLLISION: &str = "time_collision";
const REJECT_NO_CONTENT: &str = "no_content";
const REJECT_ROW_DATE: &str = "row_date";

#[derive(Clone, Debug)]
struct Candidate {
    day: Date,
    start: Option<String>,
    status: RowStatus,
    text: String,
    target: Option<usize>,
}

struct ItemJudge {
    posted: String,
    body: String,
    own: String,
    lower: Date,
    week_end: Date,
    base: Vec<Slot>,
    added: usize,
}

pub(super) struct Judged<'a> {
    pub post: &'a Post,
    pub week: (Date, Date),
    pub rows: &'a [Row],
    pub prior: &'a [Change],
}

pub(super) const fn airs(status: RowStatus) -> bool {
    matches!(status, RowStatus::Planned | RowStatus::Tentative)
}

pub(super) fn same_moment(a: (Date, &str), b: (Date, &str)) -> bool {
    normalize_day_time(a.0, a.1) == normalize_day_time(b.0, b.1)
}

pub(super) fn clock_stamp(day: Date, start: &str) -> String {
    let (day, start) = normalize_day_time(day, start);
    format!("{day} {start}")
}

fn on_slot_day(slot: &Slot, day: Date) -> bool {
    day == slot.row.day || day == normalize_day_time(slot.row.day, &slot.row.start).0
}

fn same_day(slot: &Slot, candidate: &Candidate) -> bool {
    let Some(start) = &candidate.start else {
        return on_slot_day(slot, candidate.day);
    };
    candidate.day == slot.row.day
        || normalize_day_time(slot.row.day, &slot.row.start).0
            == normalize_day_time(candidate.day, start).0
}

fn is_jst(tz: &str) -> bool {
    let chars: Vec<char> = tz.chars().collect();
    chars.len() == 3
        && chars
            .iter()
            .zip(['j', 's', 't'])
            .all(|(&c, want)| lower_char(c) == want || (want == 's' && c == 'ſ'))
}

pub(super) fn fold_item_text(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    let mut chars = text.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => {
                chars.next();
                folded.push_str(" / ");
            }
            '\n' | '\r' | '\u{2028}' | '\u{2029}' => folded.push_str(" / "),
            c if c.is_control() => folded.push(' '),
            c => folded.push(c),
        }
    }
    folded
}

pub(super) fn judge_items(input: &Judged<'_>, items: &[MatchItem]) -> Vec<Change> {
    let (mut changes, base) = judge_candidates(input, items);
    for (change, item) in changes.iter_mut().zip(items) {
        if change.kind == ChangeKind::ContentChanged
            && let Some(slot) = base.iter().find(|slot| change.targets(slot))
            && !new_source_detail(input, item, slot)
        {
            change.kind = ChangeKind::Same;
        }
    }
    changes
}

fn new_source_detail(input: &Judged<'_>, item: &MatchItem, slot: &Slot) -> bool {
    let quote = item.new_detail.trim();
    if quote.is_empty()
        || !input.post.body.contains(quote)
        || !item.text.contains(quote)
        || quote.contains(['\n', '\r'])
        || rune_count(&item.replaces) > MAX_CHANGE_TEXT_CHARS
        || ["Title:", "Channel:", "With:", "Start:"]
            .iter()
            .any(|label| quote.starts_with(label))
    {
        return false;
    }
    let detail = loose(quote);
    if detail.is_empty() || repeated_source(input.prior, item, slot) {
        return false;
    }
    let replaces = item.replaces.trim();
    let previous = loose(replaces);
    let line = slot_line(slot);
    for source in line.updates.iter().rev().chain([&line.text]) {
        let normalized = loose(source);
        if normalized.contains(&detail) {
            return false;
        }
        if !previous.is_empty() && normalized.contains(&previous)
            || !replaces.is_empty() && previous.is_empty() && nfkc(source).contains(&nfkc(replaces))
        {
            return true;
        }
    }
    replaces.is_empty()
        && !line
            .badges
            .iter()
            .any(|badge| loose(badge).contains(&detail))
}

fn repeated_source(prior: &[Change], item: &MatchItem, slot: &Slot) -> bool {
    prior
        .iter()
        .rev()
        .find(|change| change.targets(slot) && !change.text.is_empty())
        .is_some_and(|change| {
            change.kind == ChangeKind::Same && loose(&change.text) == loose(&item.text)
        })
}

pub(super) fn judge_candidates(
    input: &Judged<'_>,
    items: &[MatchItem],
) -> (Vec<Change>, Vec<Slot>) {
    let post = input.post;
    let mut judge = ItemJudge {
        posted: jst_clock(post.posted_at),
        body: drop_spaces(&post.body),
        own: drop_spaces(own_words(&post.body)),
        lower: posted_date(post.posted_at).max(input.week.0),
        week_end: input.week.1,
        base: apply_changes(input.rows, input.prior),
        added: 0,
    };
    let mut decided: Vec<Option<Change>> = Vec::with_capacity(items.len());
    let mut candidates = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let (candidate, reason) = judge.check(item);
        decided.push(reason.map(|reason| judge.reject(post, index, candidate.target, reason)));
        candidates.push(candidate);
    }
    let open: Vec<usize> = decided
        .iter()
        .zip(&candidates)
        .filter(|(change, _)| change.is_none())
        .filter_map(|(_, candidate)| candidate.target)
        .collect();
    let mut changes: Vec<Change> = decided
        .into_iter()
        .zip(&candidates)
        .enumerate()
        .map(|(index, (change, candidate))| {
            change.unwrap_or_else(|| match candidate.target {
                Some(target) if open.iter().filter(|&&t| t == target).count() > 1 => {
                    judge.reject(post, index, Some(target), REJECT_DUPLICATE_ROW)
                }
                _ => judge.compare(post, index, candidate),
            })
        })
        .collect();
    judge.reject_collisions(input, &mut changes, &candidates);
    (changes, judge.base)
}

fn base_change(post: &Post, index: usize, kind: ChangeKind) -> Change {
    let mut change = Change::new(post.id, i32::try_from(index + 1).unwrap_or(i32::MAX), kind);
    change.posted_at = Some(post.posted_at);
    change
}

const fn set_target(change: &mut Change, slot: &Slot) {
    if slot.added_post_id == 0 {
        change.slot = slot.row.ordinal;
    } else {
        change.target_post_id = slot.added_post_id;
        change.target_item = slot.added_item;
    }
}

const fn unless(same: bool, kind: ChangeKind) -> ChangeKind {
    if same { ChangeKind::Same } else { kind }
}

type Step = fn(&mut ItemJudge, &MatchItem, &mut Candidate) -> Option<&'static str>;

impl ItemJudge {
    fn check(&mut self, item: &MatchItem) -> (Candidate, Option<&'static str>) {
        let mut candidate = Candidate {
            day: Date::MIN,
            start: item.start.clone(),
            status: item.status.parse().unwrap_or(RowStatus::Planned),
            text: fold_item_text(&item.text),
            target: None,
        };
        let steps: [Step; 6] = [
            Self::check_format,
            Self::check_source,
            Self::locate,
            Self::redirect,
            Self::check_time,
            Self::place,
        ];
        let reason = steps
            .into_iter()
            .find_map(|step| step(self, item, &mut candidate));
        (candidate, reason)
    }

    #[expect(
        clippy::unused_self,
        reason = "every judging step shares the ItemJudge step signature"
    )]
    fn check_format(
        &mut self,
        item: &MatchItem,
        candidate: &mut Candidate,
    ) -> Option<&'static str> {
        let day = parse_date(&item.date);
        let status = item.status.parse::<RowStatus>().ok();
        let texts = [
            item.date.as_str(),
            item.start.as_deref().unwrap_or_default(),
            item.tz.as_deref().unwrap_or_default(),
            item.status.as_str(),
            item.text.as_str(),
            item.evidence.as_str(),
        ];
        let sized = rune_count(&candidate.text) <= MAX_CHANGE_TEXT_CHARS
            && rune_count(&item.evidence) <= MAX_CHANGE_TEXT_CHARS
            && rune_count(item.tz.as_deref().unwrap_or_default()) <= MAX_MATCH_ZONE_CHARS;
        let clock = item.start.as_deref().is_none_or(valid_clock);
        let (Some(day), Some(status)) = (day, status) else {
            return Some(REJECT_FORMAT);
        };
        if !sized || !clock || texts.iter().any(|text| text.contains('\0')) {
            return Some(REJECT_FORMAT);
        }
        candidate.day = day;
        candidate.status = status;
        None
    }

    fn check_source(
        &mut self,
        item: &MatchItem,
        candidate: &mut Candidate,
    ) -> Option<&'static str> {
        let evidence = drop_spaces(&item.evidence);
        if item.tz.as_deref().is_some_and(|tz| !is_jst(tz)) {
            return Some(REJECT_FOREIGN_ZONE);
        }
        if evidence.is_empty() || !self.body.contains(&evidence) {
            return Some(REJECT_EVIDENCE);
        }
        forges_marker(&candidate.text).then_some(REJECT_TEXT_MARKER)
    }

    fn locate(&mut self, item: &MatchItem, candidate: &mut Candidate) -> Option<&'static str> {
        if let Some(row) = item.row {
            let Some(index) = usize::try_from(row)
                .ok()
                .filter(|&r| r >= 1 && r <= self.base.len())
            else {
                return Some(REJECT_NO_SUCH_ROW);
            };
            candidate.target = Some(index - 1);
            return None;
        }
        let blocked = match candidate.status {
            RowStatus::Cancelled => true,
            RowStatus::Off => self
                .base
                .iter()
                .any(|s| s.row.day == candidate.day && airs(s.row.status)),
            RowStatus::Planned | RowStatus::Tentative => false,
        };
        blocked.then_some(REJECT_NO_SUCH_ROW)
    }

    fn redirect(&mut self, _: &MatchItem, candidate: &mut Candidate) -> Option<&'static str> {
        if let (None, Some(start)) = (candidate.target, &candidate.start) {
            candidate.target = self.base.iter().position(|slot| {
                !slot.row.start.is_empty()
                    && same_moment((slot.row.day, &slot.row.start), (candidate.day, start))
            });
        }
        None
    }

    fn check_time(&mut self, item: &MatchItem, candidate: &mut Candidate) -> Option<&'static str> {
        let slot = candidate.target.map(|target| &self.base[target]);
        let start = match (&candidate.start, slot) {
            (None, Some(slot)) if slot.row.day == candidate.day => slot.row.start.as_str(),
            (start, _) => start.as_deref().unwrap_or_default(),
        };
        if normalize_day_time(candidate.day, start).0 < self.lower {
            return Some(REJECT_DATE_RANGE);
        }
        let kind = slot.map_or(ChangeKind::Added, |slot| self.kind(slot, candidate));
        if candidate.day > self.week_end
            && !matches!(kind, ChangeKind::Moved | ChangeKind::MovedOut)
        {
            return Some(REJECT_DATE_RANGE);
        }
        if slot.is_some_and(|slot| !airs(candidate.status) && !on_slot_day(slot, candidate.day)) {
            return Some(REJECT_ROW_DATE);
        }
        let moment = MOMENT_KINDS.contains(&kind);
        let past = candidate
            .start
            .as_deref()
            .is_some_and(|start| moment && clock_stamp(candidate.day, start) < self.posted);
        (past || self.stale_quote(kind, item, slot)).then_some(REJECT_PAST_TIME)
    }

    fn stale_quote(&self, kind: ChangeKind, item: &MatchItem, slot: Option<&Slot>) -> bool {
        let Some(slot) = slot else {
            return false;
        };
        if kind != ChangeKind::ContentChanged && !MOMENT_KINDS.contains(&kind) {
            return false;
        }
        !slot.row.start.is_empty()
            && clock_stamp(slot.row.day, &slot.row.start) < self.posted
            && !self.own.contains(&drop_spaces(&item.evidence))
    }

    const fn place(&mut self, _: &MatchItem, candidate: &mut Candidate) -> Option<&'static str> {
        if candidate.target.is_some() {
            return None;
        }
        if candidate.text.is_empty() {
            return Some(REJECT_NO_CONTENT);
        }
        if self.base.len() + self.added >= MAX_ROWS {
            return Some(REJECT_SLOT_LIMIT);
        }
        self.added += 1;
        None
    }

    fn kind(&self, slot: &Slot, candidate: &Candidate) -> ChangeKind {
        match candidate.status {
            RowStatus::Off => return unless(slot.row.status == RowStatus::Off, ChangeKind::Off),
            RowStatus::Cancelled => {
                return unless(
                    slot.row.status == RowStatus::Cancelled,
                    ChangeKind::Cancelled,
                );
            }
            RowStatus::Planned | RowStatus::Tentative => {}
        }
        if !same_day(slot, candidate) {
            return if candidate.day > self.week_end {
                ChangeKind::MovedOut
            } else {
                ChangeKind::Moved
            };
        }
        airing_kind(slot, candidate)
    }

    fn compare(&self, post: &Post, index: usize, candidate: &Candidate) -> Change {
        let Some(target) = candidate.target else {
            let mut change = base_change(post, index, ChangeKind::Added);
            change.text.clone_from(&candidate.text);
            change.day = Some(candidate.day);
            change.start = Some(candidate.start.clone().unwrap_or_default());
            change.status = Some(candidate.status);
            return change;
        };
        let slot = &self.base[target];
        let mut change = base_change(post, index, self.kind(slot, candidate));
        change.text.clone_from(&candidate.text);
        set_target(&mut change, slot);
        fill_values(&mut change, slot, candidate);
        change
    }

    fn reject(&self, post: &Post, index: usize, target: Option<usize>, reason: &str) -> Change {
        let mut change = base_change(post, index, ChangeKind::Rejected);
        reason.clone_into(&mut change.reason);
        if let Some(slot) = target
            .map(|target| &self.base[target])
            .filter(|slot| slot.added_post_id == 0)
        {
            change.slot = slot.row.ordinal;
        }
        change
    }

    fn reject_collisions(
        &self,
        input: &Judged<'_>,
        changes: &mut [Change],
        candidates: &[Candidate],
    ) {
        loop {
            let applied: Vec<Change> = input.prior.iter().chain(changes.iter()).cloned().collect();
            let slots = apply_changes(input.rows, &applied);
            let hits = self.collisions(&slots, changes, candidates);
            if hits.is_empty() {
                return;
            }
            for index in hits {
                changes[index] = self.reject(
                    input.post,
                    index,
                    candidates[index].target,
                    REJECT_TIME_COLLISION,
                );
            }
        }
    }

    fn collisions(
        &self,
        slots: &[Slot],
        changes: &[Change],
        candidates: &[Candidate],
    ) -> Vec<usize> {
        let mut hits = Vec::new();
        for (index, change) in changes.iter().enumerate() {
            if !change.kind.applied() || change.kind == ChangeKind::MovedOut {
                continue;
            }
            let target = candidates[index].target;
            let at = target.or_else(|| added_slot(slots, change));
            let Some(at) = at else {
                continue;
            };
            let after = &slots[at];
            if after.row.start.is_empty() || (target.is_some() && self.unmoved(at, after)) {
                continue;
            }
            if slots
                .iter()
                .enumerate()
                .any(|(k, other)| k != at && collides(other, after))
            {
                hits.push(index);
            }
        }
        hits
    }

    fn unmoved(&self, at: usize, after: &Slot) -> bool {
        let before = &self.base[at];
        airs(before.row.status)
            && same_moment(
                (before.row.day, &before.row.start),
                (after.row.day, &after.row.start),
            )
    }
}

fn added_slot(slots: &[Slot], change: &Change) -> Option<usize> {
    slots
        .iter()
        .position(|slot| slot.added_post_id == change.post_id && slot.added_item == change.item)
}

fn collides(other: &Slot, after: &Slot) -> bool {
    airs(other.row.status)
        && !other.row.start.is_empty()
        && same_moment(
            (other.row.day, &other.row.start),
            (after.row.day, &after.row.start),
        )
}

fn airing_kind(slot: &Slot, candidate: &Candidate) -> ChangeKind {
    match (slot.row.status, candidate.status) {
        (RowStatus::Off, _) => ChangeKind::Added,
        (RowStatus::Cancelled, _) | (RowStatus::Tentative, RowStatus::Planned) => {
            ChangeKind::Confirmed
        }
        (status, RowStatus::Tentative) if status != RowStatus::Tentative => ChangeKind::Tentative,
        _ => match &candidate.start {
            Some(start)
                if !same_moment((slot.row.day, &slot.row.start), (candidate.day, start)) =>
            {
                ChangeKind::TimeChanged
            }
            _ if !candidate.text.is_empty() => ChangeKind::ContentChanged,
            _ => ChangeKind::Same,
        },
    }
}

fn fill_values(change: &mut Change, slot: &Slot, candidate: &Candidate) {
    match change.kind {
        ChangeKind::Off => {
            change.start = Some(String::new());
            change.status = Some(RowStatus::Off);
        }
        ChangeKind::Cancelled => change.status = Some(RowStatus::Cancelled),
        ChangeKind::MovedOut => {
            change.day = Some(candidate.day);
            change.start.clone_from(&candidate.start);
            change.status = Some(candidate.status);
        }
        ChangeKind::Moved => {
            change.day = Some(candidate.day);
            change.start = Some(candidate.start.clone().unwrap_or_default());
            change.status = Some(candidate.status);
        }
        ChangeKind::Added
        | ChangeKind::Confirmed
        | ChangeKind::Tentative
        | ChangeKind::TimeChanged => {
            fill_moment(change, slot, candidate);
        }
        ChangeKind::Same | ChangeKind::ContentChanged => same_values(change, slot, candidate),
        ChangeKind::Rejected => {}
    }
}

fn fill_moment(change: &mut Change, slot: &Slot, candidate: &Candidate) {
    change.start = match change.kind {
        ChangeKind::Tentative => Some(candidate.start.clone().unwrap_or_default()),
        _ => candidate.start.clone(),
    };
    change.status = (change.kind != ChangeKind::TimeChanged).then_some(candidate.status);
    if candidate.start.is_some() && candidate.day != slot.row.day {
        change.day = Some(candidate.day);
    }
}

fn same_values(change: &mut Change, slot: &Slot, candidate: &Candidate) {
    match candidate.status {
        RowStatus::Off => {
            change.start = Some(String::new());
            change.status = Some(RowStatus::Off);
        }
        RowStatus::Cancelled => change.status = Some(RowStatus::Cancelled),
        RowStatus::Planned | RowStatus::Tentative => {
            change.day = Some(slot.row.day);
            change.status = Some(candidate.status);
            if candidate.start.is_some() {
                change.start = Some(slot.row.start.clone());
            }
        }
    }
}
