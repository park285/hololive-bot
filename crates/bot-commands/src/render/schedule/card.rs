use hololive_api_shared::scheduleposter::{ChangeKind, PublishedSchedule, RowStatus, Slot};
use hololive_render::Photo;
use hololive_render_schedule::{Card, Item, Status};
use hololive_store::member::Member;
use time::Duration;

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

pub(in crate::render) fn card(
    member: &Member,
    schedule: &PublishedSchedule,
    photo: Option<Photo>,
    highlight: &[i64],
) -> Card {
    let shift = Duration::days(i64::from(schedule.rows_day_shift));
    Card {
        channel_id: member.channel_id.clone(),
        member_name: member.display_name().to_owned(),
        week_start: schedule.week.start() + shift,
        week_end: schedule.week.end() + shift,
        extracted_at: schedule.updated_at(),
        items: schedule
            .slots()
            .iter()
            .map(|s| item(s, highlight))
            .collect(),
        photo,
        variant: None,
        provisional: schedule.provisional,
    }
}
