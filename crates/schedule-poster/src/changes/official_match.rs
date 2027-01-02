use std::borrow::Cow;

use hololive_api_shared::scheduleposter::{
    Change, ChangeKind, MAX_CHANGE_TEXT_CHARS, MAX_ROWS, RowStatus, Slot, apply_changes,
    validate_changes,
};
use hololive_render_schedule::same_text;
use time::Duration;

use super::super::check::{RowChecker, cap_warnings, has_japanese, verified_terms};
use super::super::dates::{jst_clock, parse_date, posted_date};
use super::super::extracted::{ExtractedRow, TranslatedRow};
use super::super::service::Shared;
use super::super::text::{clip_chars, loose};
use super::items::{airs, clock_stamp, fold_item_text, on_slot_day, same_moment, set_target};
use super::progress::Report;
use super::streams::cluster::{
    EntryRole, ParsedEntry, build_clusters, entry_body_lines, official_video_id, parse_entry,
};
use super::streams::{StreamCast, is_official_guest_post};
use super::translate::slot_line;
use super::{ChangeError, ENTRY_HEAD, REASON_INVALID_CHANGES, Work};
use crate::collab::{
    MAX_KOREAN_CAST, cap_korean_cast, is_placeholder_title, same_cast_name, title_signals_multi_pov,
};

const NEARBY_AMBIGUOUS_WINDOW: Duration = Duration::hours(2);
const MULTI_POV_LOOKUP_WINDOW: Duration = Duration::hours(1);
const MIN_OVERLAP_CHARS: usize = 3;

fn title_overlaps(slot_source: &str, official_title: &str) -> bool {
    let slot = loose(slot_source);
    let title = loose(official_title);
    if slot.is_empty() || title.is_empty() {
        return false;
    }
    slot == title
        || (title.chars().count() >= MIN_OVERLAP_CHARS && slot.contains(&title))
        || (slot.chars().count() >= MIN_OVERLAP_CHARS && title.contains(&slot))
}

fn slot_title_overlaps(slot: &Slot, official_title: &str) -> bool {
    let line = slot_line(slot);
    line.updates
        .iter()
        .rev()
        .chain([&line.text, &slot.row.source_text])
        .filter(|source| !is_placeholder_title("", source))
        .any(|source| title_overlaps(source, official_title))
}

fn merge_with_ko(existing: &[String], incoming: &[String]) -> Vec<String> {
    let mut merged = existing.to_vec();
    for guest in incoming {
        if !merged.iter().any(|kept| same_cast_name(kept, guest)) {
            merged.push(guest.clone());
        }
    }
    cap_korean_cast(&mut merged);
    merged
}

fn merge_tags_ko(existing: &[String], incoming: &[String]) -> Vec<String> {
    let mut merged = existing.to_vec();
    for tag in incoming {
        if merged.len() < MAX_KOREAN_CAST && !merged.iter().any(|kept| same_text(kept, tag)) {
            merged.push(tag.clone());
        }
    }
    merged.truncate(MAX_KOREAN_CAST);
    merged
}

fn shares_with_ko(existing: &[String], incoming: &[String]) -> bool {
    existing
        .iter()
        .any(|left| incoming.iter().any(|right| same_cast_name(left, right)))
}

fn resolved_place_ko(existing_place: &str, incoming_place: &str, multi_pov: bool) -> String {
    if multi_pov {
        String::new()
    } else if existing_place.is_empty() {
        incoming_place.to_owned()
    } else {
        existing_place.to_owned()
    }
}

fn combined_name_source<'a>(base: &'a str, existing: Option<&Slot>) -> Cow<'a, str> {
    let Some(slot) = existing else {
        return Cow::Borrowed(base);
    };
    let mut combined = base.to_owned();
    for extra in std::iter::once(slot.row.source_text.as_str())
        .chain(slot.row.with_ko.iter().map(String::as_str))
        .chain(std::iter::once(slot.row.place_ko.as_str()))
        .filter(|part| !part.is_empty())
    {
        combined.push(' ');
        combined.push_str(extra);
    }
    Cow::Owned(combined)
}

struct OfficialFacts<'a> {
    day: time::Date,
    start: String,
    starts_at: time::OffsetDateTime,
    parsed: ParsedEntry<'a>,
    folded_text: String,
    name_source: String,
    with_ko: Vec<String>,
    place_ko: String,
    channel_present: bool,
    title_multi_pov: bool,
}

fn parse_official_facts<'a>(
    work: &'a Work<'_>,
    cast: &StreamCast<'_>,
) -> Option<OfficialFacts<'a>> {
    let post = work.case.post;
    if !is_official_guest_post(post) {
        return None;
    }
    let start_idx = post
        .body
        .match_indices(ENTRY_HEAD)
        .find(|(index, _)| post.body[..*index].ends_with("\n\n"))?
        .0;
    let block = &post.body[start_idx..];
    let parsed: ParsedEntry<'a> = parse_entry(block)?;
    if parsed.role != EntryRole::Guest {
        return None;
    }
    let (day_text, clock_text) = parsed.start.split_once(' ')?;
    let day = parse_date(day_text)?;
    let starts_at = parsed.starts_at?;
    let schedule = work.case.schedule;
    let lower = posted_date(post.posted_at).max(schedule.week.start());
    if day < lower || day > schedule.week.end() {
        return None;
    }
    if clock_stamp(day, clock_text) < jst_clock(post.posted_at) {
        return None;
    }
    let target_channel = work.case.target.channel_id.as_str();
    let with_ko = cast.korean_with_from_names(&parsed.with, target_channel);
    if with_ko.iter().any(|name| has_japanese(name)) {
        return None;
    }
    let title_multi_pov = title_signals_multi_pov(parsed.title);
    let channel_present = parsed.channel.is_some();
    let host_id = parsed
        .channel
        .map(|name| cast.resolve(name))
        .filter(|id| !id.is_empty());
    let place_ko = if title_multi_pov {
        String::new()
    } else {
        cast.korean_place(host_id, target_channel)
    };
    let folded_text = clip_chars(
        &fold_item_text(&entry_body_lines(block)),
        MAX_CHANGE_TEXT_CHARS,
    );
    if folded_text.is_empty() {
        return None;
    }
    let mut name_parts = Vec::with_capacity(2 + parsed.with.len());
    name_parts.push(parsed.title);
    if let Some(channel) = parsed.channel {
        name_parts.push(channel);
    }
    name_parts.extend(parsed.with.iter().copied());
    Some(OfficialFacts {
        day,
        start: clock_text.to_owned(),
        starts_at,
        parsed,
        folded_text,
        name_source: name_parts.join(" "),
        with_ko,
        place_ko,
        channel_present,
        title_multi_pov,
    })
}

struct TranslationFill<'a> {
    title_source: &'a ExtractedRow,
    name_source: &'a str,
    checker: &'a RowChecker<'a>,
    with_ko: Vec<String>,
    place_ko: String,
    existing: Option<&'a Slot>,
}

fn fill_from_translation(
    change: &mut Change,
    translated: TranslatedRow,
    fill: TranslationFill<'_>,
) {
    let (tags_ko, note_ko, replaced_note) = if let Some(slot) = fill.existing {
        let replaced_note = !slot.row.note_ko.is_empty();
        let note = if replaced_note {
            slot.row.note_ko.clone()
        } else {
            translated.note_ko.clone()
        };
        (
            merge_tags_ko(&slot.row.tags_ko, &translated.tags_ko),
            note,
            replaced_note,
        )
    } else {
        (
            translated.tags_ko.clone(),
            translated.note_ko.clone(),
            false,
        )
    };
    let mut terms_out = translated.terms;
    terms_out.retain(|term| {
        let used_in_kept = translated.title_ko.contains(&term.ko)
            || fill.with_ko.iter().any(|name| name.contains(&term.ko))
            || fill.place_ko.contains(&term.ko)
            || tags_ko.iter().any(|tag| tag.contains(&term.ko))
            || note_ko.contains(&term.ko);
        let used_in_replaced = translated.place_ko.contains(&term.ko)
            || translated
                .with_ko
                .iter()
                .any(|name| name.contains(&term.ko))
            || translated.tags_ko.iter().any(|tag| tag.contains(&term.ko))
            || (replaced_note && translated.note_ko.contains(&term.ko));
        used_in_kept || !used_in_replaced
    });
    let effective = TranslatedRow {
        with_ko: fill.with_ko,
        place_ko: fill.place_ko,
        tags_ko,
        note_ko,
        terms: terms_out,
        ..translated
    };
    let terms = verified_terms(fill.title_source, &effective);
    let warnings = cap_warnings(fill.checker.warnings_with_names(
        fill.title_source,
        fill.name_source,
        &effective,
    ));
    change.title_ko = effective.title_ko;
    change.with_ko = effective.with_ko;
    change.place_ko = effective.place_ko;
    change.tags_ko = effective.tags_ko;
    change.note_ko = effective.note_ko;
    change.doubt_ko = effective.doubt_ko;
    change.terms = terms;
    change.warnings = warnings;
}

fn nearby_ambiguous(slots: &[Slot], facts: &OfficialFacts<'_>) -> bool {
    slots.iter().any(|slot| {
        if !airs(slot.row.status)
            || slot.row.start.is_empty()
            || same_moment((slot.row.day, &slot.row.start), (facts.day, &facts.start))
        {
            return false;
        }
        let close = slot
            .row
            .jst_start()
            .is_some_and(|start| (start - facts.starts_at).abs() <= NEARBY_AMBIGUOUS_WINDOW);
        close
            && (is_placeholder_title(&slot.row.title_ko, &slot.row.source_text)
                || shares_with_ko(&slot.row.with_ko, &facts.with_ko)
                || slot_title_overlaps(slot, facts.parsed.title))
    })
}

impl Shared {
    async fn is_multi_pov_cluster(
        &self,
        work: &Work<'_>,
        cast: &StreamCast<'_>,
        facts: &OfficialFacts<'_>,
    ) -> Result<bool, ChangeError> {
        let after = facts.starts_at - MULTI_POV_LOOKUP_WINDOW;
        let before = facts.starts_at + MULTI_POV_LOOKUP_WINDOW;
        let target_channel = work.case.target.channel_id.as_str();
        let videos = self
            .store
            .official_guest_videos(after, before)
            .await
            .map_err(|e| ChangeError::failed("list official collabs for multi-pov check", e))?;
        let mut streams = self
            .store
            .official_streams(&videos)
            .await
            .map_err(|e| ChangeError::failed("load official collabs for multi-pov check", e))?;
        let own_upcoming = self
            .store
            .target_upcoming_streams(target_channel, after, before)
            .await
            .map_err(|e| ChangeError::failed("load target upcoming for multi-pov check", e))?;
        for stream in own_upcoming {
            streams.entry(stream.video_id.clone()).or_insert(stream);
        }
        let clusters = build_clusters(&streams, target_channel, cast, after, before);
        let matched = official_video_id(&work.case.post.body)
            .and_then(|video_id| {
                clusters
                    .iter()
                    .find(|cluster| cluster.stream_by_video(video_id).is_some())
            })
            .or_else(|| {
                clusters
                    .iter()
                    .find(|cluster| cluster.matches_parsed(&facts.parsed, target_channel, cast))
            });
        Ok(matched.is_some_and(|cluster| cluster.multi_pov))
    }

    pub(super) async fn try_match_official_guest(
        &self,
        work: &Work<'_>,
        prior: &[Change],
    ) -> Result<Option<(Vec<Change>, Report)>, ChangeError> {
        let roster = self.roster().map_err(|error| {
            ChangeError::failed("load members for official guest fast-path", error)
        })?;
        let cast = StreamCast::new(&roster);
        let Some(facts) = parse_official_facts(work, &cast) else {
            return Ok(None);
        };
        let slots = apply_changes(&work.case.schedule.rows, prior);
        let same_time: Vec<&Slot> = slots
            .iter()
            .filter(|slot| {
                !slot.row.start.is_empty()
                    && same_moment((slot.row.day, &slot.row.start), (facts.day, &facts.start))
            })
            .collect();
        if let [slot] = same_time.as_slice() {
            if !airs(slot.row.status) {
                return Ok(None);
            }
            let multi_pov = facts.title_multi_pov
                || (!facts.channel_present
                    && !slot.row.place_ko.is_empty()
                    && self.is_multi_pov_cluster(work, &cast, &facts).await?);
            return self.match_existing_slot(work, slot, facts, multi_pov).await;
        }
        if !same_time.is_empty() || slots.len() >= MAX_ROWS {
            return Ok(None);
        }
        let has_untimed = slots.iter().any(|slot| {
            on_slot_day(slot, facts.day) && slot.row.start.is_empty() && airs(slot.row.status)
        });
        let has_off = slots
            .iter()
            .any(|slot| slot.row.day == facts.day && slot.row.status == RowStatus::Off);
        if has_untimed || has_off || nearby_ambiguous(&slots, &facts) {
            return Ok(None);
        }
        let row = ExtractedRow {
            status: RowStatus::Planned.into_str().to_owned(),
            text: facts.parsed.title.to_owned(),
            ..ExtractedRow::default()
        };
        let change = self
            .translate_one_change(work, &row, |translated, checker| {
                let mut change = Change::new(work.case.post.id, 1, ChangeKind::Added);
                change.posted_at = Some(work.case.post.posted_at);
                change.day = Some(facts.day);
                change.start = Some(facts.start.clone());
                change.status = Some(RowStatus::Planned);
                change.text.clone_from(&facts.folded_text);
                fill_from_translation(
                    &mut change,
                    translated,
                    TranslationFill {
                        title_source: &row,
                        name_source: &facts.name_source,
                        checker,
                        with_ko: facts.with_ko.clone(),
                        place_ko: facts.place_ko.clone(),
                        existing: None,
                    },
                );
                change
            })
            .await?;
        Ok(Some((vec![change], Report { translated: 1 })))
    }

    async fn match_existing_slot(
        &self,
        work: &Work<'_>,
        slot: &Slot,
        facts: OfficialFacts<'_>,
        multi_pov: bool,
    ) -> Result<Option<(Vec<Change>, Report)>, ChangeError> {
        let tentative = slot.row.status == RowStatus::Tentative;
        let kind = if tentative {
            ChangeKind::Confirmed
        } else {
            ChangeKind::ContentChanged
        };
        if slot.row.edited_at.is_none()
            && is_placeholder_title(&slot.row.title_ko, &slot.row.source_text)
        {
            let row = ExtractedRow {
                status: RowStatus::Planned.into_str().to_owned(),
                text: facts.parsed.title.to_owned(),
                ..ExtractedRow::default()
            };
            let with_ko = merge_with_ko(&slot.row.with_ko, &facts.with_ko);
            let place_ko = resolved_place_ko(&slot.row.place_ko, &facts.place_ko, multi_pov);
            let name_source = combined_name_source(&facts.name_source, Some(slot));
            let change = self
                .translate_one_change(work, &row, |translated, checker| {
                    let mut change = Change::new(work.case.post.id, 1, kind);
                    change.posted_at = Some(work.case.post.posted_at);
                    set_target(&mut change, slot);
                    change.day = Some(slot.row.day);
                    change.start = Some(slot.row.start.clone());
                    change.status = Some(RowStatus::Planned);
                    change.text.clone_from(&facts.folded_text);
                    fill_from_translation(
                        &mut change,
                        translated,
                        TranslationFill {
                            title_source: &row,
                            name_source: &name_source,
                            checker,
                            with_ko: with_ko.clone(),
                            place_ko: place_ko.clone(),
                            existing: Some(slot),
                        },
                    );
                    change
                })
                .await?;
            return Ok(Some((vec![change], Report { translated: 1 })));
        }
        if !slot_title_overlaps(slot, facts.parsed.title) {
            return Ok(None);
        }
        let merged_with = merge_with_ko(&slot.row.with_ko, &facts.with_ko);
        let clear_place = multi_pov && !slot.row.place_ko.is_empty();
        if !tentative && !clear_place && merged_with == slot.row.with_ko {
            let mut change = Change::new(work.case.post.id, 1, ChangeKind::Same);
            change.posted_at = Some(work.case.post.posted_at);
            set_target(&mut change, slot);
            change.day = Some(slot.row.day);
            change.start = Some(slot.row.start.clone());
            change.status = Some(slot.row.status);
            change.text = facts.folded_text;
            let changes = vec![change];
            validate_changes(&changes)
                .map_err(|e| ChangeError::fault(REASON_INVALID_CHANGES, e))?;
            return Ok(Some((changes, Report::default())));
        }
        let mut change = Change::new(work.case.post.id, 1, kind);
        change.posted_at = Some(work.case.post.posted_at);
        set_target(&mut change, slot);
        change.day = Some(slot.row.day);
        change.start = Some(slot.row.start.clone());
        change.status = Some(RowStatus::Planned);
        change.text = facts.folded_text;
        change.title_ko.clone_from(&slot.row.title_ko);
        change.with_ko = merged_with;
        change.place_ko = resolved_place_ko(&slot.row.place_ko, &facts.place_ko, multi_pov);
        change.tags_ko.clone_from(&slot.row.tags_ko);
        change.note_ko.clone_from(&slot.row.note_ko);
        let changes = vec![change];
        validate_changes(&changes).map_err(|e| ChangeError::fault(REASON_INVALID_CHANGES, e))?;
        Ok(Some((changes, Report::default())))
    }
}

#[cfg(test)]
mod tests;
