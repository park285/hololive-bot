use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};

use hololive_shared::member::Roster;
use time::macros::offset;
use time::{Duration, OffsetDateTime};

use super::filter::{is_cancelled_before_live, is_noise};
use super::query::{RawStream, start_gap};
use super::reverse::ReverseCollab;
use super::title::{auto_tags, clean_title, normalize_spaces};
use crate::scheduleposter::{MAX_ROWS, Row, RowStatus};

pub(super) const MAX_GUEST_CAST: usize = 8;
const MATCH_WINDOW: Duration = Duration::minutes(30);
pub(super) const SAME_SLOT_WINDOW: Duration = Duration::minutes(5);
const SAME_SLOT_TIER: u8 = 3;
const MAX_WITH_ITEMS: usize = 40;
const MAX_TAG_ITEMS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ParticipantKey<'a> {
    Channel(&'a str),
    External(String),
}

enum HostKind {
    Roster(String),
    External(String),
    Unknown { count_in_cast: bool },
}

impl HostKind {
    const fn channel(&self) -> &str {
        match self {
            Self::Roster(id) | Self::External(id) => id.as_str(),
            Self::Unknown { .. } => "",
        }
    }

    fn is_target(&self, target_channel: &str) -> bool {
        matches!(self, Self::Roster(id) if id == target_channel)
    }

    const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown { .. })
    }

    const fn counts_as_unknown(&self) -> bool {
        matches!(
            self,
            Self::Unknown {
                count_in_cast: true
            }
        )
    }
}

struct PreparedEntry {
    starts_at: OffsetDateTime,
    scheduled_at: Option<OffsetDateTime>,
    ended_at: Option<OffsetDateTime>,
    host: HostKind,
    from_session: bool,
    provider_rank: u8,
    participant_channels: Vec<String>,
    external_guests: HashSet<String>,
    observed_at: Option<OffsetDateTime>,
    multi_pov: bool,
    upgraded: bool,
    row: Row,
}

impl PreparedEntry {
    fn start_gap(&self, at: OffsetDateTime) -> Duration {
        start_gap(self.starts_at, self.scheduled_at, at)
    }
}

pub(super) struct BuildContext<'a> {
    pub(super) target_channel: &'a str,
    pub(super) now: OffsetDateTime,
    pub(super) roster: &'a Roster,
}

pub(super) fn build_schedule_rows(
    ctx: &BuildContext<'_>,
    raw_streams: Vec<RawStream>,
    reverse_collabs: Vec<ReverseCollab>,
) -> (Vec<Row>, Option<OffsetDateTime>) {
    let (cancelled, streams): (Vec<_>, Vec<_>) = merge_by_video_id(raw_streams)
        .into_iter()
        .filter(|stream| is_eligible_for_target(stream, ctx.target_channel, ctx.roster))
        .partition(is_cancelled_before_live);
    let surviving = streams
        .into_iter()
        .filter(|stream| !is_noise(stream, ctx.now))
        .collect();
    let entries: Vec<PreparedEntry> = suppress_blank_video_duplicates(surviving)
        .into_iter()
        .map(|stream| stream_to_entry(stream, ctx.target_channel, ctx.roster))
        .collect();
    let mut entries = collapse_multi_pov(entries, ctx.target_channel);
    merge_reverse_collabs(
        &mut entries,
        reverse_collabs,
        &cancelled,
        ctx.target_channel,
    );
    sort_entries(&mut entries);
    entries.truncate(MAX_ROWS);
    let watermark = entries.iter().filter_map(|entry| entry.observed_at).max();
    let rows = entries
        .into_iter()
        .enumerate()
        .map(|(index, mut entry)| {
            entry.row.ordinal = i32::try_from(index + 1).unwrap_or(i32::MAX);
            entry.row
        })
        .collect();
    (rows, watermark)
}

fn sort_entries(entries: &mut [PreparedEntry]) {
    entries.sort_by(|left, right| {
        left.starts_at
            .cmp(&right.starts_at)
            .then_with(|| left.row.day.cmp(&right.row.day))
            .then_with(|| left.row.start.cmp(&right.row.start))
            .then_with(|| left.host.channel().cmp(right.host.channel()))
            .then_with(|| left.row.title_ko.cmp(&right.row.title_ko))
    });
}

fn provider_rank(provider: &str) -> u8 {
    match provider {
        "holodex" => 3,
        "youtubejs" => 2,
        "hololive_official" => 1,
        _ => 0,
    }
}

fn stream_priority(stream: &RawStream) -> (bool, u8, Option<OffsetDateTime>) {
    (
        stream.from_session,
        provider_rank(&stream.provider),
        stream.observed_at,
    )
}

fn merge_pair(mut primary: RawStream, secondary: RawStream) -> RawStream {
    merge_flags(&mut primary, &secondary);
    fill_empty(&mut primary.host_channel_id, secondary.host_channel_id);
    if primary.title.trim().is_empty() {
        primary.title = secondary.title;
    }
    fill_empty(&mut primary.topic_id, secondary.topic_id);
    for name in secondary.collabo_talent_names {
        if !primary.collabo_talent_names.contains(&name) {
            primary.collabo_talent_names.push(name);
        }
    }
    primary.observed_at = primary.observed_at.max(secondary.observed_at);
    primary.scheduled_at = primary.scheduled_at.or(secondary.scheduled_at);
    primary
}

fn fill_empty(target: &mut String, fallback: String) {
    if target.is_empty() {
        *target = fallback;
    }
}

fn merge_flags(primary: &mut RawStream, secondary: &RawStream) {
    if matches!(secondary.is_premiere, Some(true)) || primary.is_premiere.is_none() {
        primary.is_premiere = secondary.is_premiere;
    }
    if primary.availability.is_none()
        || secondary.availability.as_deref() == Some("PUBLIC_UNAVAILABLE")
    {
        primary.availability.clone_from(&secondary.availability);
    }
    if primary.end_reason.is_none()
        || secondary.end_reason.as_deref() == Some("CANCELLED_BEFORE_LIVE")
    {
        primary.end_reason.clone_from(&secondary.end_reason);
    }
    primary.is_short |= secondary.is_short;
    if primary.broadcast_type.is_none() {
        primary.broadcast_type.clone_from(&secondary.broadcast_type);
    }
}

fn merge_by_video_id(streams: Vec<RawStream>) -> Vec<RawStream> {
    let mut by_id: BTreeMap<String, RawStream> = BTreeMap::new();
    let mut blank = Vec::new();
    for stream in streams {
        if stream.video_id.is_empty() {
            blank.push(stream);
            continue;
        }
        match by_id.remove(&stream.video_id) {
            None => {
                by_id.insert(stream.video_id.clone(), stream);
            }
            Some(existing) => {
                let merged = if stream_priority(&stream) > stream_priority(&existing) {
                    merge_pair(stream, existing)
                } else {
                    merge_pair(existing, stream)
                };
                by_id.insert(merged.video_id.clone(), merged);
            }
        }
    }
    blank.extend(by_id.into_values());
    blank
}

fn resolve_channel<'a>(roster: &'a Roster, name: &str) -> Option<&'a str> {
    roster
        .find(name)
        .map(|member| member.channel_id.as_str())
        .or_else(|| roster.resolve(name))
}

fn is_eligible_for_target(stream: &RawStream, target_channel: &str, roster: &Roster) -> bool {
    if stream.host_channel_id == target_channel {
        return true;
    }
    let mut participants: HashSet<ParticipantKey<'_>> = HashSet::new();
    if !stream.host_channel_id.is_empty() {
        participants.insert(ParticipantKey::Channel(&stream.host_channel_id));
    }
    for name in &stream.collabo_talent_names {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = match resolve_channel(roster, trimmed) {
            Some(channel) => ParticipantKey::Channel(channel),
            None => ParticipantKey::External(normalize_spaces(trimmed).to_lowercase()),
        };
        participants.insert(key);
    }
    let unknown_host = usize::from(stream.host_channel_id.is_empty());
    participants.contains(&ParticipantKey::Channel(target_channel))
        && participants.len() + unknown_host <= MAX_GUEST_CAST
}

fn suppress_blank_video_duplicates(streams: Vec<RawStream>) -> Vec<RawStream> {
    let (mut kept, mut blank): (Vec<_>, Vec<_>) = streams
        .into_iter()
        .partition(|stream| !stream.video_id.is_empty());
    blank.sort_by(|left, right| {
        left.host_channel_id
            .cmp(&right.host_channel_id)
            .then_with(|| left.starts_at.cmp(&right.starts_at))
            .then_with(|| Reverse(left.observed_at).cmp(&Reverse(right.observed_at)))
    });
    for candidate in blank {
        let duplicate = kept.iter().any(|existing| {
            existing.host_channel_id == candidate.host_channel_id
                && existing.start_gap(candidate.starts_at) <= MATCH_WINDOW
        });
        if !duplicate {
            kept.push(candidate);
        }
    }
    kept
}

fn stream_to_entry(stream: RawStream, target_channel: &str, roster: &Roster) -> PreparedEntry {
    let host_member = (!stream.host_channel_id.is_empty())
        .then(|| roster.find(&stream.host_channel_id))
        .flatten();
    let jst = stream.starts_at.to_offset(offset!(+9));
    let title = clean_title(&stream.title, host_member, roster);
    let cast = stream_participants(&stream, target_channel, roster);
    let place_ko = if stream.host_channel_id == target_channel {
        String::new()
    } else {
        host_member.map_or_default(|member| format!("{} 채널", member.display_name()))
    };
    let tags_ko = auto_tags(
        stream.availability.as_deref(),
        stream.broadcast_type.as_deref(),
    );
    let mut row = Row::new(jst.date(), RowStatus::Planned, stream.title);
    row.start = format!("{:02}:{:02}", jst.hour(), jst.minute());
    "JST".clone_into(&mut row.tz);
    row.title_ko = title;
    row.with_ko = cast.with_ko;
    row.place_ko = place_ko;
    row.tags_ko = tags_ko;
    let host = if stream.host_channel_id.is_empty() {
        HostKind::Unknown {
            count_in_cast: true,
        }
    } else if host_member.is_some() {
        HostKind::Roster(stream.host_channel_id)
    } else {
        HostKind::External(stream.host_channel_id)
    };
    PreparedEntry {
        starts_at: stream.starts_at,
        scheduled_at: stream.scheduled_at,
        ended_at: stream.ended_at,
        host,
        from_session: stream.from_session,
        provider_rank: provider_rank(&stream.provider),
        participant_channels: cast.channels,
        external_guests: cast.external,
        observed_at: stream.observed_at,
        multi_pov: false,
        upgraded: false,
        row,
    }
}

fn is_disjoint_run(left: &PreparedEntry, right: &PreparedEntry) -> bool {
    left.ended_at.is_some_and(|end| end <= right.starts_at)
        || right.ended_at.is_some_and(|end| end <= left.starts_at)
}

fn is_same_collab_pov(
    primary: &PreparedEntry,
    other: &PreparedEntry,
    target_channel: &str,
) -> bool {
    let delta = (primary.starts_at - other.starts_at).abs();
    if delta > MATCH_WINDOW {
        return false;
    }
    if shares_other_member(
        &primary.participant_channels,
        &other.participant_channels,
        target_channel,
    ) {
        return true;
    }
    delta <= SAME_SLOT_WINDOW && !is_disjoint_run(primary, other)
}

fn find_matching_pov(
    candidates: &[PreparedEntry],
    other: &PreparedEntry,
    target_channel: &str,
) -> Option<usize> {
    candidates
        .iter()
        .enumerate()
        .filter(|(_, existing)| is_same_collab_pov(existing, other, target_channel))
        .min_by_key(|(idx, existing)| {
            (
                (existing.starts_at - other.starts_at).abs(),
                existing.starts_at,
                *idx,
            )
        })
        .map(|(idx, _)| idx)
}

pub(super) fn push_unique_with_ko(dest: &mut Vec<String>, guest: String) {
    if dest.len() >= MAX_WITH_ITEMS {
        return;
    }
    let key = normalize_spaces(&guest).to_lowercase();
    if key.is_empty()
        || dest
            .iter()
            .any(|existing| normalize_spaces(existing).to_lowercase() == key)
    {
        return;
    }
    dest.push(guest);
}

fn merge_tags(dest: &mut Vec<String>, extra: &[String]) {
    for tag in extra {
        if dest.len() < MAX_TAG_ITEMS && !dest.contains(tag) {
            dest.push(tag.clone());
        }
    }
    dest.truncate(MAX_TAG_ITEMS);
}

fn absorb_pov(primary: &mut PreparedEntry, secondary: PreparedEntry, target_channel: &str) {
    let primary_ch = primary.host.channel();
    let secondary_ch = secondary.host.channel();
    if primary_ch != target_channel
        && !primary_ch.is_empty()
        && !secondary_ch.is_empty()
        && primary_ch != secondary_ch
    {
        primary.multi_pov = true;
        primary.row.place_ko.clear();
    }
    if let HostKind::Unknown { count_in_cast } = &mut primary.host {
        *count_in_cast &= secondary.host.counts_as_unknown();
    }
    for ch in secondary.participant_channels {
        if !primary.participant_channels.contains(&ch) {
            primary.participant_channels.push(ch);
        }
    }
    primary.external_guests.extend(secondary.external_guests);
    for guest in secondary.row.with_ko {
        push_unique_with_ko(&mut primary.row.with_ko, guest);
    }
    merge_tags(&mut primary.row.tags_ko, &secondary.row.tags_ko);
    primary.observed_at = primary.observed_at.max(secondary.observed_at);
}

fn within_guest_cast_limit(entry: &PreparedEntry) -> bool {
    let unknown_host = usize::from(entry.host.counts_as_unknown());
    entry.participant_channels.len() + entry.external_guests.len() + unknown_host <= MAX_GUEST_CAST
}

fn sort_guest_priority(guests: &mut [PreparedEntry]) {
    guests.sort_by(|left, right| {
        left.host
            .is_unknown()
            .cmp(&right.host.is_unknown())
            .then_with(|| Reverse(left.from_session).cmp(&Reverse(right.from_session)))
            .then_with(|| Reverse(left.provider_rank).cmp(&Reverse(right.provider_rank)))
            .then_with(|| left.starts_at.cmp(&right.starts_at))
            .then_with(|| left.host.channel().cmp(right.host.channel()))
            .then_with(|| left.row.title_ko.cmp(&right.row.title_ko))
    });
}

fn collapse_multi_pov(entries: Vec<PreparedEntry>, target_channel: &str) -> Vec<PreparedEntry> {
    let (mut target_entries, mut guests): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|entry| entry.host.is_target(target_channel));
    sort_entries(&mut target_entries);
    sort_guest_priority(&mut guests);

    let mut remaining_guests = Vec::with_capacity(guests.len());
    for guest in guests {
        if let Some(idx) = find_matching_pov(&target_entries, &guest, target_channel) {
            absorb_pov(&mut target_entries[idx], guest, target_channel);
        } else {
            remaining_guests.push(guest);
        }
    }

    let mut kept_guests: Vec<PreparedEntry> = Vec::with_capacity(remaining_guests.len());
    for guest in remaining_guests {
        if let Some(idx) = find_matching_pov(&kept_guests, &guest, target_channel) {
            absorb_pov(&mut kept_guests[idx], guest, target_channel);
        } else {
            kept_guests.push(guest);
        }
    }
    kept_guests.retain(within_guest_cast_limit);

    target_entries.extend(kept_guests);
    sort_entries(&mut target_entries);
    target_entries
}

struct SeenGuests<'a> {
    channels: HashSet<&'a str>,
    external: HashSet<String>,
}

struct StreamCast {
    with_ko: Vec<String>,
    channels: Vec<String>,
    external: HashSet<String>,
}

fn stream_participants(stream: &RawStream, target_channel: &str, roster: &Roster) -> StreamCast {
    let mut seen = SeenGuests {
        channels: HashSet::from([target_channel]),
        external: HashSet::new(),
    };
    let mut with_ko = Vec::new();
    let mut channels = vec![target_channel.to_owned()];
    if !stream.host_channel_id.is_empty() && stream.host_channel_id != target_channel {
        seen.channels.insert(stream.host_channel_id.as_str());
        channels.push(stream.host_channel_id.clone());
        if let Some(host) = roster.find(&stream.host_channel_id) {
            with_ko.push(host.display_name().to_owned());
        }
    }
    for raw in &stream.collabo_talent_names {
        push_guest_name(raw.trim(), roster, &mut seen, (&mut with_ko, &mut channels));
    }
    StreamCast {
        with_ko,
        channels,
        external: seen.external,
    }
}

fn push_guest_name<'a>(
    trimmed: &str,
    roster: &'a Roster,
    seen: &mut SeenGuests<'a>,
    out: (&mut Vec<String>, &mut Vec<String>),
) {
    let (names, resolved) = out;
    if trimmed.is_empty() {
        return;
    }
    if let Some(channel) = resolve_channel(roster, trimmed) {
        if seen.channels.insert(channel) {
            resolved.push(channel.to_owned());
            if names.len() < MAX_WITH_ITEMS
                && let Some(member) = roster.find(channel)
            {
                names.push(member.display_name().to_owned());
            }
        }
    } else {
        let normalized = normalize_spaces(trimmed);
        if seen.external.insert(normalized.to_lowercase()) && names.len() < MAX_WITH_ITEMS {
            names.push(normalized);
        }
    }
}

fn shares_other_member(
    entry_channels: &[String],
    rev_channels: &[String],
    target_channel: &str,
) -> bool {
    entry_channels
        .iter()
        .any(|ch| ch != target_channel && rev_channels.contains(ch))
}

fn reverse_match_tier(
    entry: &PreparedEntry,
    rev: &ReverseCollab,
    target_channel: &str,
) -> Option<u8> {
    let gap = entry.start_gap(rev.starts_at);
    if entry.upgraded || gap > MATCH_WINDOW {
        return None;
    }
    let shared_cast = shares_other_member(
        &entry.participant_channels,
        &rev.cast_channels,
        target_channel,
    );
    let same_slot = shared_cast && gap <= SAME_SLOT_WINDOW;
    host_match_tier(entry, rev, (target_channel, shared_cast))
        .or_else(|| same_slot.then_some(SAME_SLOT_TIER))
}

fn host_match_tier(
    entry: &PreparedEntry,
    rev: &ReverseCollab,
    (target_channel, shared_cast): (&str, bool),
) -> Option<u8> {
    match &entry.host {
        HostKind::Roster(host_id) if host_id == target_channel => {
            let matched = match rev.host.as_deref() {
                Some(host) => host == target_channel,
                None => shared_cast,
            };
            matched.then_some(1)
        }
        HostKind::Roster(host_id) => {
            if entry.multi_pov {
                return shared_cast.then_some(0);
            }
            let host_ok = rev.host.as_deref().is_none_or(|host| host == host_id);
            (host_ok && rev.cast_channels.contains(host_id)).then_some(0)
        }
        HostKind::External(_) => {
            let matched = if entry.multi_pov {
                shared_cast
            } else {
                rev.host.is_none() && shared_cast
            };
            matched.then_some(0)
        }
        HostKind::Unknown { .. } => shared_cast.then_some(2),
    }
}

fn cancels_only_venue(stream: &RawStream, rev: &ReverseCollab, target_channel: &str) -> bool {
    let host = stream.host_channel_id.as_str();
    let only_venue = match rev.host.as_deref() {
        Some(venue) => venue == host,
        None => {
            host != target_channel
                && rev.external_guests.is_empty()
                && rev.cast_channels.iter().any(|ch| ch == host)
                && rev
                    .cast_channels
                    .iter()
                    .all(|ch| ch == host || ch == target_channel)
        }
    };
    only_venue
        && stream.start_gap(rev.starts_at) <= MATCH_WINDOW
        && stream.observed_at.is_some_and(|at| at > rev.updated_at)
}

fn merge_reverse_collabs(
    entries: &mut Vec<PreparedEntry>,
    reverse_collabs: Vec<ReverseCollab>,
    cancelled: &[RawStream],
    target_channel: &str,
) {
    let mut unmatched = Vec::new();
    for rev in reverse_collabs {
        let best = entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                let tier = reverse_match_tier(entry, &rev, target_channel)?;
                Some((tier, entry.start_gap(rev.starts_at), entry.starts_at, idx))
            })
            .min()
            .map(|(_, _, _, idx)| idx);
        if let Some(idx) = best {
            upgrade_with_reverse(&mut entries[idx], rev, target_channel);
        } else if !cancelled
            .iter()
            .any(|stream| cancels_only_venue(stream, &rev, target_channel))
        {
            unmatched.push(reverse_to_entry(rev));
        }
    }
    entries.extend(unmatched);
    entries.retain(|entry| entry.host.is_target(target_channel) || within_guest_cast_limit(entry));
}

fn upgrade_with_reverse(entry: &mut PreparedEntry, rev: ReverseCollab, target_channel: &str) {
    entry.upgraded = true;
    if let HostKind::Unknown { count_in_cast } = &mut entry.host {
        *count_in_cast &= rev.host.is_none();
    }
    for ch in rev.cast_channels {
        if !entry.participant_channels.contains(&ch) {
            entry.participant_channels.push(ch);
        }
    }
    entry.external_guests.extend(rev.external_guests);
    entry.row.title_ko = rev.korean.title_ko;
    let mut with_ko = rev.korean.with_ko;
    for existing in &entry.row.with_ko {
        push_unique_with_ko(&mut with_ko, existing.clone());
    }
    entry.row.with_ko = with_ko;
    if entry.host.is_target(target_channel) || entry.multi_pov {
        entry.row.place_ko.clear();
    } else if entry.row.place_ko.is_empty() && !rev.korean.place_ko.is_empty() {
        entry.row.place_ko = rev.korean.place_ko;
    }
    let mut tags_ko = rev.korean.tags_ko;
    merge_tags(&mut tags_ko, &entry.row.tags_ko);
    entry.row.tags_ko = tags_ko;
    entry.observed_at = entry.observed_at.max(Some(rev.updated_at));
}

fn reverse_to_entry(rev: ReverseCollab) -> PreparedEntry {
    let mut row = Row::new(rev.day, RowStatus::Planned, rev.korean.title_ko.clone());
    row.start = rev.start;
    row.end = rev.end;
    "JST".clone_into(&mut row.tz);
    row.title_ko = rev.korean.title_ko;
    row.with_ko = rev.korean.with_ko;
    row.place_ko = rev.korean.place_ko;
    row.tags_ko = rev.korean.tags_ko;
    let host = match rev.host {
        Some(id) => HostKind::Roster(id),
        None => HostKind::Unknown {
            count_in_cast: false,
        },
    };
    PreparedEntry {
        starts_at: rev.starts_at,
        scheduled_at: None,
        ended_at: None,
        host,
        from_session: false,
        provider_rank: 0,
        participant_channels: rev.cast_channels,
        external_guests: rev.external_guests,
        observed_at: Some(rev.updated_at),
        multi_pov: false,
        upgraded: true,
        row,
    }
}
