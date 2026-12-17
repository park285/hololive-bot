use hololive_render::Photo;
use hololive_render::schedulecard::{Card, Item, Status};
use hololive_shared::member::Member;
use time::Duration;

use crate::bot::collectedschedule::CollectedSchedule;
use crate::scheduleposter::{ChangeKind, PublishedSchedule, Row, RowStatus, Slot};

const fn status(row: RowStatus) -> Status {
    match row {
        RowStatus::Planned => Status::Planned,
        RowStatus::Tentative => Status::Tentative,
        RowStatus::Cancelled => Status::Cancelled,
        RowStatus::Off => Status::Off,
    }
}

fn from_post(slot: &Slot) -> bool {
    slot.steps.iter().any(|s| {
        matches!(
            s.change.kind,
            ChangeKind::Added | ChangeKind::Moved | ChangeKind::Off
        )
    })
}

fn item(slot: &Slot, highlight: &[i64]) -> Item {
    let row = &slot.row;
    let mut item = Item::new(row.day, status(row.status));
    item.start.clone_from(&row.start);
    item.end.clone_from(&row.end);
    item.converted = !row.source_zone.is_empty();
    item.from_post = from_post(slot);
    item.title.clone_from(&row.title_ko);
    item.with.clone_from(&row.with_ko);
    item.place.clone_from(&row.place_ko);
    item.tags.clone_from(&row.tags_ko);
    item.note.clone_from(&row.note_ko);
    item.highlight = slot
        .steps
        .iter()
        .any(|s| highlight.contains(&s.change.post_id));
    if slot.time_changed {
        if slot.orig_day == Some(row.day) {
            item.prev_start.clone_from(&slot.orig_start);
        } else {
            item.moved_from = slot.orig_day;
        }
    }
    item
}

fn collected_item(row: &Row) -> Item {
    let mut item = Item::new(row.day, status(row.status));
    item.start.clone_from(&row.start);
    item.end.clone_from(&row.end);
    item.title.clone_from(&row.title_ko);
    item.with.clone_from(&row.with_ko);
    item.place.clone_from(&row.place_ko);
    item.tags.clone_from(&row.tags_ko);
    item.note.clone_from(&row.note_ko);
    item
}

pub(in crate::bot::render) struct CollectedCardInput<'a> {
    pub(in crate::bot::render) member: &'a Member,
    pub(in crate::bot::render) schedule: &'a CollectedSchedule,
    pub(in crate::bot::render) photo: Option<&'a Photo>,
}

pub(in crate::bot::render) fn collected_card(input: &CollectedCardInput<'_>) -> Card {
    let schedule = input.schedule;
    Card {
        channel_id: input.member.channel_id.clone(),
        member_name: input.member.display_name().to_owned(),
        week_start: schedule.week.start(),
        week_end: schedule.week.end(),
        extracted_at: schedule.collected_at,
        items: schedule.rows.iter().map(collected_item).collect(),
        photo: input.photo.cloned(),
        variant: None,
        provisional: true,
    }
}

pub(in crate::bot::render) struct CardInput<'a> {
    pub(in crate::bot::render) member: &'a Member,
    pub(in crate::bot::render) schedule: &'a PublishedSchedule,
    pub(in crate::bot::render) photo: Option<&'a Photo>,
    pub(in crate::bot::render) highlight: &'a [i64],
}

pub(in crate::bot::render) fn card(input: &CardInput<'_>) -> Card {
    let schedule = input.schedule;
    let shift = Duration::days(i64::from(schedule.rows_day_shift));
    Card {
        channel_id: input.member.channel_id.clone(),
        member_name: input.member.display_name().to_owned(),
        week_start: schedule.week.start() + shift,
        week_end: schedule.week.end() + shift,
        extracted_at: schedule.updated_at(),
        items: schedule
            .slots()
            .iter()
            .map(|s| item(s, input.highlight))
            .collect(),
        photo: input.photo.cloned(),
        variant: None,
        provisional: false,
    }
}
