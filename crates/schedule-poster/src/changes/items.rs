use hololive_api_shared::scheduleposter::{
    Change, ChangeKind, MAX_CHANGE_TEXT_CHARS, MAX_ROWS, Post, Row, RowStatus, Slot, apply_changes,
    normalize_day_time,
};
use time::{Date, OffsetDateTime};

use super::super::check::valid_clock;
use super::super::dates::{jst_clock, parse_date, posted_date};
use super::super::extracted::{DetailKind, MatchItem};
use super::super::prompt::forges_marker;
use super::super::text::{drop_spaces, loose, lower_char, nfkc, rune_count};
use super::case::{ENTRY_HEAD, own_words};
use super::progress::{ChangeHint, JudgedChange, JudgedChanges};
use super::streams::cluster::{EntryRole, ParsedEntry, parse_entry};
use super::streams::is_official_guest_post;
use super::translate::slot_line;
use crate::collab::title_signals_multi_pov;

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
    detail_kind: Option<DetailKind>,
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

pub(super) fn on_slot_day(slot: &Slot, day: Date) -> bool {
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

#[cfg(test)]
pub(super) fn judge_items(input: &Judged<'_>, items: &[MatchItem]) -> Vec<Change> {
    judge_items_with_hints(input, items).into_changes()
}

pub(super) fn judge_items_with_hints(input: &Judged<'_>, items: &[MatchItem]) -> JudgedChanges {
    let (mut changes, candidates, base) = judge_candidate_details(input, items);
    for ((change, candidate), item) in changes.iter_mut().zip(&candidates).zip(items) {
        let Some(slot) = base.iter().find(|slot| change.targets(slot)) else {
            continue;
        };
        if change.kind == ChangeKind::ContentChanged {
            if !keeps_content_change(input, item, candidate.detail_kind, slot) {
                change.kind = ChangeKind::Same;
            }
        } else if matches!(
            change.kind,
            ChangeKind::TimeChanged
                | ChangeKind::Confirmed
                | ChangeKind::Moved
                | ChangeKind::MovedOut
                | ChangeKind::Tentative
                | ChangeKind::Cancelled
        ) && !change.text.is_empty()
            && candidate.detail_kind.is_some()
            && !keeps_content_change(input, item, candidate.detail_kind, slot)
        {
            change.text.clear();
        }
    }
    let items = changes
        .into_iter()
        .zip(&candidates)
        .zip(items)
        .map(|((change, candidate), item)| JudgedChange {
            change,
            hint: ChangeHint::from_candidate(candidate.detail_kind, item),
        })
        .collect();
    JudgedChanges { items }
}

fn keeps_content_change(
    input: &Judged<'_>,
    item: &MatchItem,
    detail_kind: Option<DetailKind>,
    slot: &Slot,
) -> bool {
    match detail_kind {
        Some(DetailKind::None) => return false,
        Some(DetailKind::Venue) if blocked_official_venue(input, item, slot) => return false,
        Some(
            DetailKind::TitleOrPlan
            | DetailKind::Participants
            | DetailKind::Venue
            | DetailKind::AccessOrPlatform
            | DetailKind::RemarkOnly,
        )
        | None => {}
    }
    new_source_detail(input, item, slot)
}

fn official_blocks(body: &str) -> Vec<&str> {
    body.match_indices(ENTRY_HEAD)
        .filter(|(index, _)| *index == 0 || body[..*index].ends_with("\n\n"))
        .map(|(index, _)| {
            let rest = &body[index..];
            rest.split_once("\n\n").map_or(rest, |(block, _)| block)
        })
        .collect()
}

fn non_official_body(post: &Post) -> &str {
    if is_official_guest_post(post) {
        return "";
    }
    post.body
        .match_indices(ENTRY_HEAD)
        .find(|(index, _)| *index == 0 || post.body[..*index].ends_with("\n\n"))
        .map_or(post.body.as_str(), |(index, _)| {
            post.body[..index].trim_end_matches('\n')
        })
}

fn official_block_fields(block: &str) -> Vec<String> {
    block
        .lines()
        .filter(|line| {
            ["Title:", "Channel:", "With:", "Start:"]
                .iter()
                .any(|label| line.starts_with(label))
        })
        .map(drop_spaces)
        .collect()
}

fn text_copies_official_block(text: &str, block: &str) -> bool {
    let fields = official_block_fields(block);
    if fields.is_empty() {
        return false;
    }
    text.lines()
        .flat_map(|line| line.split(" / "))
        .map(drop_spaces)
        .any(|part| !part.is_empty() && fields.iter().any(|field| field == &part))
}

fn entry_matches_moment(parsed: &ParsedEntry<'_>, item: &MatchItem, slot: &Slot) -> bool {
    if !slot.row.start.is_empty() && parsed.start == clock_stamp(slot.row.day, &slot.row.start) {
        return true;
    }
    if let (Some(day), Some(start)) = (parse_date(&item.date), item.start.as_deref()) {
        return parsed.start == clock_stamp(day, start);
    }
    false
}

fn entry_matches_day(parsed: &ParsedEntry<'_>, item: &MatchItem, slot: &Slot) -> bool {
    let Some(day) = parsed.starts_at.map(OffsetDateTime::date) else {
        return false;
    };
    on_slot_day(slot, day) || parse_date(&item.date).is_some_and(|want| want == day)
}

fn guest_venue_blocked(parsed: &ParsedEntry<'_>, slot: &Slot) -> bool {
    parsed.role == EntryRole::Guest
        && (!slot.row.place_ko.trim().is_empty()
            || title_signals_multi_pov(parsed.title)
            || parsed.channel.is_none()
            || slot_signals_multi_pov(slot))
}

fn slot_signals_multi_pov(slot: &Slot) -> bool {
    title_signals_multi_pov(&slot.row.source_text)
        || title_signals_multi_pov(&slot.row.title_ko)
        || slot
            .steps
            .iter()
            .any(|step| title_signals_multi_pov(&step.change.text))
}

fn blocked_official_venue(input: &Judged<'_>, item: &MatchItem, slot: &Slot) -> bool {
    let parsed_blocks: Vec<(&str, ParsedEntry<'_>)> = official_blocks(&input.post.body)
        .into_iter()
        .filter_map(|block| parse_entry(block).map(|parsed| (block, parsed)))
        .collect();
    if parsed_blocks.is_empty() {
        return false;
    }
    let evidence = drop_spaces(&item.evidence);
    let quote = item.new_detail.trim();
    let copies_official = parsed_blocks
        .iter()
        .any(|(block, _)| text_copies_official_block(&item.text, block));
    let non_official = non_official_body(input.post);
    if !non_official.is_empty()
        && !copies_official
        && !evidence.is_empty()
        && drop_spaces(non_official).contains(&evidence)
        && (quote.is_empty() || non_official.contains(quote))
    {
        return false;
    }
    let cited: Vec<&(&str, ParsedEntry<'_>)> = parsed_blocks
        .iter()
        .filter(|(block, _)| {
            text_copies_official_block(&item.text, block)
                || (!evidence.is_empty() && drop_spaces(block).contains(&evidence))
        })
        .collect();
    let pool: Vec<&ParsedEntry<'_>> = if cited.is_empty() {
        parsed_blocks.iter().map(|(_, parsed)| parsed).collect()
    } else {
        cited.into_iter().map(|(_, parsed)| parsed).collect()
    };
    let moment_matched: Vec<&ParsedEntry<'_>> = pool
        .iter()
        .copied()
        .filter(|parsed| entry_matches_moment(parsed, item, slot))
        .collect();
    let day_matched: Vec<&ParsedEntry<'_>> = if moment_matched.is_empty() {
        pool.iter()
            .copied()
            .filter(|parsed| entry_matches_day(parsed, item, slot))
            .collect()
    } else {
        Vec::new()
    };
    let targets = if !moment_matched.is_empty() {
        &moment_matched
    } else if !day_matched.is_empty() {
        &day_matched
    } else {
        &pool
    };
    targets
        .iter()
        .any(|parsed| guest_venue_blocked(parsed, slot))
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
    let (changes, _, base) = judge_candidate_details(input, items);
    (changes, base)
}

fn judge_candidate_details(
    input: &Judged<'_>,
    items: &[MatchItem],
) -> (Vec<Change>, Vec<Candidate>, Vec<Slot>) {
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
    (changes, candidates, judge.base)
}

fn base_change(post: &Post, index: usize, kind: ChangeKind) -> Change {
    let mut change = Change::new(post.id, i32::try_from(index + 1).unwrap_or(i32::MAX), kind);
    change.posted_at = Some(post.posted_at);
    change
}

pub(super) const fn set_target(change: &mut Change, slot: &Slot) {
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

impl ItemJudge {
    fn check(&mut self, item: &MatchItem) -> (Candidate, Option<&'static str>) {
        let mut candidate = Candidate {
            day: Date::MIN,
            start: item.start.clone(),
            status: RowStatus::Planned,
            detail_kind: None,
            text: fold_item_text(&item.text),
            target: None,
        };
        let reason = Self::check_format(item, &mut candidate)
            .or_else(|| self.check_source(item, &candidate))
            .or_else(|| self.locate(item, &mut candidate))
            .or_else(|| self.check_time(item, &candidate))
            .or_else(|| self.place(&candidate));
        (candidate, reason)
    }

    fn check_format(item: &MatchItem, candidate: &mut Candidate) -> Option<&'static str> {
        let day = parse_date(&item.date);
        let status = item.status.parse::<RowStatus>().ok();
        let texts = [
            item.date.as_str(),
            item.start.as_deref().unwrap_or_default(),
            item.tz.as_deref().unwrap_or_default(),
            item.status.as_str(),
            item.detail_kind.as_str(),
            item.text.as_str(),
            item.evidence.as_str(),
        ];
        let sized = rune_count(&candidate.text) <= MAX_CHANGE_TEXT_CHARS
            && rune_count(&item.evidence) <= MAX_CHANGE_TEXT_CHARS
            && rune_count(item.tz.as_deref().unwrap_or_default()) <= MAX_MATCH_ZONE_CHARS;
        let clock = item.start.as_deref().is_none_or(valid_clock);
        let detail_kind = item.detail_kind().ok();
        let (Some(day), Some(status), Some(detail_kind)) = (day, status, detail_kind) else {
            return Some(REJECT_FORMAT);
        };
        if !sized || !clock || texts.iter().any(|text| text.contains('\0')) {
            return Some(REJECT_FORMAT);
        }
        candidate.day = day;
        candidate.status = status;
        candidate.detail_kind = detail_kind;
        None
    }

    fn check_source(&self, item: &MatchItem, candidate: &Candidate) -> Option<&'static str> {
        let evidence = drop_spaces(&item.evidence);
        if item.tz.as_deref().is_some_and(|tz| !is_jst(tz)) {
            return Some(REJECT_FOREIGN_ZONE);
        }
        if evidence.is_empty() || !self.body.contains(&evidence) {
            return Some(REJECT_EVIDENCE);
        }
        forges_marker(&candidate.text).then_some(REJECT_TEXT_MARKER)
    }

    fn locate(&self, item: &MatchItem, candidate: &mut Candidate) -> Option<&'static str> {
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
        if blocked {
            return Some(REJECT_NO_SUCH_ROW);
        }
        if let Some(start) = &candidate.start {
            candidate.target = self.base.iter().position(|slot| {
                !slot.row.start.is_empty()
                    && same_moment((slot.row.day, &slot.row.start), (candidate.day, start))
            });
        }
        None
    }

    fn check_time(&self, item: &MatchItem, candidate: &Candidate) -> Option<&'static str> {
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

    const fn place(&mut self, candidate: &Candidate) -> Option<&'static str> {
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
