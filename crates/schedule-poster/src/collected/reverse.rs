use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use hololive_api_shared::scheduleposter::{
    Korean, Participants, PublishedSchedule, Row, RowStatus, WEEKLY_POST_MIN, Week, apply_changes,
    normalize_day_time,
};
use hololive_store::member::Roster;
use time::{Date, Duration, OffsetDateTime};

use super::guests::{MAX_GUEST_CAST, push_unique_with_ko};
use super::title::{MAX_TITLE_CHARS, normalize_spaces, truncate_chars};
use crate::collab::SAME_SLOT_WINDOW;

const REVERSE_DEDUP_WINDOW: Duration = Duration::minutes(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReverseCollab {
    pub(super) starts_at: OffsetDateTime,
    pub(super) day: Date,
    pub(super) start: String,
    pub(super) end: String,
    pub(super) owner: String,
    pub(super) host: Option<String>,
    pub(super) cast_channels: Vec<String>,
    pub(super) external_guests: HashSet<String>,
    pub(super) source_text: String,
    pub(super) korean: Korean,
    pub(super) updated_at: OffsetDateTime,
}

struct PosterContext<'a> {
    target_channel: &'a str,
    week: Week,
    roster: &'a Roster,
    by_owner: HashMap<&'a str, Vec<&'a PublishedSchedule>>,
}

pub(super) fn collect_reverse_collabs(
    target_channel: &str,
    week: Week,
    roster: &Roster,
    others: &[(String, PublishedSchedule)],
) -> Vec<ReverseCollab> {
    let mut by_owner: HashMap<&str, Vec<&PublishedSchedule>> = HashMap::new();
    for (channel, schedule) in others {
        by_owner.entry(channel).or_default().push(schedule);
    }
    let ctx = PosterContext {
        target_channel,
        week,
        roster,
        by_owner,
    };
    let mut found = Vec::new();
    for (owner_channel, schedule) in others {
        if let Some(owner) = roster.find(owner_channel) {
            append_poster_collabs(&ctx, owner, schedule, &mut found);
        }
    }
    dedup_reverse_collabs(found, target_channel)
}

const fn poster_order(schedule: &PublishedSchedule) -> (OffsetDateTime, i64) {
    (schedule.posted_at, schedule.poster_id)
}

fn shifted_span(schedule: &PublishedSchedule) -> (Date, Date) {
    let shift = Duration::days(i64::from(schedule.rows_day_shift));
    (schedule.week.start() + shift, schedule.week.end() + shift)
}

fn is_superseded_day(
    others: &[&PublishedSchedule],
    current: &PublishedSchedule,
    day: Date,
) -> bool {
    let current_order = poster_order(current);
    others.iter().any(|candidate| {
        if poster_order(candidate) <= current_order {
            return false;
        }
        let (start, end) = shifted_span(candidate);
        (start..=end).contains(&day)
    })
}

fn is_visible_poster_day(schedule: &PublishedSchedule, row: &Row) -> bool {
    let (start, end) = shifted_span(schedule);
    if (start..=end).contains(&row.day) {
        return true;
    }
    if row.source_zone.is_empty() || row.start.is_empty() {
        return false;
    }
    let fold = Duration::days(2);
    row.day >= start - fold && row.day <= end + fold
}

fn append_poster_collabs(
    ctx: &PosterContext<'_>,
    owner: &hololive_store::member::Member,
    schedule: &PublishedSchedule,
    found: &mut Vec<ReverseCollab>,
) {
    let same_owner = ctx
        .by_owner
        .get(owner.channel_id.as_str())
        .map_or(&[][..], Vec::as_slice);
    let changes = if schedule
        .changes
        .iter()
        .all(|change| change.post_id < WEEKLY_POST_MIN)
    {
        Cow::Borrowed(schedule.changes.as_slice())
    } else {
        Cow::Owned(
            schedule
                .changes
                .iter()
                .filter(|change| change.post_id < WEEKLY_POST_MIN)
                .cloned()
                .collect(),
        )
    };
    let updated_at = schedule.updated_at_with(&changes);
    for slot in apply_changes(&schedule.rows, &changes) {
        if slot.added_post_id != 0
            || !is_visible_poster_day(schedule, &slot.row)
            || is_superseded_day(same_owner, schedule, slot.row.day)
        {
            continue;
        }
        if let Some(collab) = reverse_collab_from_row(
            ctx.target_channel,
            ctx.week,
            owner,
            ctx.roster,
            &slot.row,
            updated_at,
        ) {
            found.push(collab);
        }
    }
}

fn normalized_end(row: &Row, normalized_day: Date) -> String {
    if row.end.is_empty() {
        return String::new();
    }
    if normalized_day == row.day {
        return row.end.clone();
    }
    let (end_day, end_clock) = normalize_day_time(row.day, &row.end);
    if end_day == normalized_day {
        end_clock
    } else {
        String::new()
    }
}

fn reverse_source_text(row: &Row, title_ko: &str) -> String {
    let normalized = normalize_spaces(&row.source_text);
    if !normalized.is_empty() {
        return truncate_chars(&normalized, MAX_TITLE_CHARS);
    }
    let fallback = normalize_spaces(title_ko);
    if !fallback.is_empty() {
        return truncate_chars(&fallback, MAX_TITLE_CHARS);
    }
    "コラボ".to_owned()
}

fn reverse_collab_from_row(
    target_channel: &str,
    week: Week,
    owner: &hololive_store::member::Member,
    roster: &Roster,
    row: &Row,
    updated_at: OffsetDateTime,
) -> Option<ReverseCollab> {
    if row.status != RowStatus::Planned || row.start.is_empty() || !row.doubt_ko.is_empty() {
        return None;
    }
    let (day, start) = normalize_day_time(row.day, &row.start);
    if !(week.start()..=week.end()).contains(&day) {
        return None;
    }
    let starts_at = row.jst_start()?;
    let cast = Participants::read(owner, roster, row);
    let external_guests = cast.external_guests(row);
    if !cast.channels.contains(&target_channel)
        || Participants::has_overflow_marker(row)
        || cast.channels.len() + external_guests.len() > MAX_GUEST_CAST
    {
        return None;
    }
    let mut cast_channels: Vec<String> = cast.channels.iter().map(|id| (*id).to_owned()).collect();
    cast_channels.sort_unstable();
    let korean = cast.for_channel(target_channel, row);
    let source_text = reverse_source_text(row, &korean.title_ko);
    Some(ReverseCollab {
        starts_at,
        day,
        start,
        end: normalized_end(row, day),
        owner: owner.channel_id.clone(),
        host: cast.host.map(str::to_owned),
        cast_channels,
        external_guests,
        source_text,
        korean,
        updated_at,
    })
}

fn merge_reverse_pair(
    existing: &mut ReverseCollab,
    candidate: ReverseCollab,
    target_channel: &str,
) {
    for ch in candidate.cast_channels {
        if !existing.cast_channels.contains(&ch) {
            existing.cast_channels.push(ch);
        }
    }
    existing.cast_channels.sort_unstable();
    existing.external_guests.extend(candidate.external_guests);
    for guest in candidate.korean.with_ko {
        push_unique_with_ko(&mut existing.korean.with_ko, guest);
    }
    for tag in candidate.korean.tags_ko {
        if existing.korean.tags_ko.len() < 3 && !existing.korean.tags_ko.contains(&tag) {
            existing.korean.tags_ko.push(tag);
        }
    }
    merge_reverse_host(
        existing,
        candidate.host,
        candidate.korean.place_ko,
        target_channel,
    );
    existing.updated_at = existing.updated_at.max(candidate.updated_at);
}

fn merge_reverse_host(
    existing: &mut ReverseCollab,
    candidate_host: Option<String>,
    candidate_place: String,
    target_channel: &str,
) {
    match (&existing.host, candidate_host) {
        (Some(left), Some(right)) if left != &right => {
            existing.host = None;
            existing.korean.place_ko.clear();
        }
        (None, Some(host)) => {
            if host == target_channel {
                existing.korean.place_ko.clear();
            } else if existing.korean.place_ko.is_empty() && !candidate_place.is_empty() {
                existing.korean.place_ko = candidate_place;
            }
            existing.host = Some(host);
        }
        _ => {
            if existing.host.as_deref() != Some(target_channel)
                && existing.korean.place_ko.is_empty()
                && !candidate_place.is_empty()
            {
                existing.korean.place_ko = candidate_place;
            }
        }
    }
}

fn dedup_reverse_collabs(
    mut collabs: Vec<ReverseCollab>,
    target_channel: &str,
) -> Vec<ReverseCollab> {
    collabs.sort_by(|left, right| {
        left.starts_at
            .cmp(&right.starts_at)
            .then_with(|| {
                Reverse(left.korean.with_ko.len()).cmp(&Reverse(right.korean.with_ko.len()))
            })
            .then_with(|| {
                left.korean
                    .place_ko
                    .is_empty()
                    .cmp(&right.korean.place_ko.is_empty())
            })
            .then_with(|| Reverse(left.updated_at).cmp(&Reverse(right.updated_at)))
            .then_with(|| left.korean.title_ko.cmp(&right.korean.title_ko))
    });
    let mut kept: Vec<ReverseCollab> = Vec::with_capacity(collabs.len());
    for candidate in collabs {
        if let Some(existing) = kept
            .iter_mut()
            .find(|existing| same_collab(existing, &candidate))
        {
            merge_reverse_pair(existing, candidate, target_channel);
        } else {
            kept.push(candidate);
        }
    }
    kept.retain(|collab| {
        collab.cast_channels.len() + collab.external_guests.len() <= MAX_GUEST_CAST
    });
    kept
}

fn same_collab(left: &ReverseCollab, right: &ReverseCollab) -> bool {
    if left.owner == right.owner {
        return false;
    }
    let gap = (left.starts_at - right.starts_at).abs();
    gap <= SAME_SLOT_WINDOW
        || (gap <= REVERSE_DEDUP_WINDOW
            && left.cast_channels.contains(&right.owner)
            && right.cast_channels.contains(&left.owner))
}
