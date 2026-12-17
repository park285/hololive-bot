use hololive_api_shared::scheduleposter::{Change, ChangeKind, PublishedSchedule, RowStatus};
use hololive_render::schedulecard::{Item, Status};
use time::OffsetDateTime;
use time::macros::datetime;

use super::support::{
    LATE23, LATE25, RowSpec, card_schedule, november, published, recorded, row, schedule_member,
};
use crate::render::schedule::{CardInput, card};

pub(super) fn item(day: u8, start: &str, status: Status, title: &str) -> Item {
    let mut item = Item::new(november(day), status);
    start.clone_into(&mut item.start);
    title.clone_into(&mut item.title);
    item
}

fn moved(mut item: Item, from: u8) -> Item {
    item.moved_from = Some(november(from));
    item
}

fn prev(mut item: Item, start: &str) -> Item {
    start.clone_into(&mut item.prev_start);
    item
}

fn posted(mut item: Item) -> Item {
    item.from_post = true;
    item
}

pub(super) fn plain(schedule: &PublishedSchedule) -> hololive_render::schedulecard::Card {
    card(&CardInput {
        member: &schedule_member(),
        schedule,
        photo: None,
        highlight: &[],
    })
}

pub(super) fn at(day: u8, hour: u8) -> OffsetDateTime {
    november(day)
        .with_hms(hour, 0, 0)
        .expect("time")
        .assume_utc()
}

pub(super) fn ch(post: i64, item: i32, kind: ChangeKind) -> Change {
    Change::new(post, item, kind)
}

const fn spec<'a>(day: u8, start: &'a str, status: RowStatus, title: &'a str) -> RowSpec<'a> {
    RowSpec {
        day,
        start,
        status,
        title,
    }
}

pub(super) fn changed_schedule() -> PublishedSchedule {
    let mut first = row(1, &spec(9, "20:30", RowStatus::Planned, "잡담"));
    LATE23.clone_into(&mut first.end);
    let rows = vec![
        first,
        row(2, &spec(10, "18:30", RowStatus::Planned, "게임")),
        row(3, &spec(11, "19:00", RowStatus::Planned, "노래")),
        row(4, &spec(13, "18:00", RowStatus::Planned, "잡담")),
        row(5, &spec(13, LATE25, RowStatus::Planned, "심야")),
        row(6, &spec(14, "22:00", RowStatus::Planned, "ASMR")),
    ];
    let mut schedule = published(7, at(9, 3), rows);
    schedule.changes = changed_changes();
    schedule
}

fn changed_changes() -> Vec<Change> {
    let mut added = ch(104, 1, ChangeKind::Added);
    (added.day, added.start, added.status) = (
        Some(november(15)),
        Some("17:00".into()),
        Some(RowStatus::Planned),
    );
    "콜라보".clone_into(&mut added.title_ko);
    let mut moved_out = ch(103, 2, ChangeKind::MovedOut);
    (moved_out.slot, moved_out.day) = (6, Some(november(20)));
    let mut late = ch(103, 1, ChangeKind::TimeChanged);
    (late.slot, late.day, late.start) = (5, Some(november(14)), Some("02:00".into()));
    let mut content = ch(102, 2, ChangeKind::ContentChanged);
    content.slot = 4;
    "마인크래프트".clone_into(&mut content.title_ko);
    let mut cancelled = ch(102, 1, ChangeKind::Cancelled);
    (cancelled.slot, cancelled.status) = (3, Some(RowStatus::Cancelled));
    let mut moved_in = ch(101, 2, ChangeKind::Moved);
    (moved_in.slot, moved_in.day, moved_in.start) = (2, Some(november(12)), Some("19:30".into()));
    moved_in.status = Some(RowStatus::Planned);
    let mut earlier = ch(101, 1, ChangeKind::TimeChanged);
    (earlier.slot, earlier.start) = (1, Some("21:30".into()));
    vec![
        recorded(added, at(12, 7)),
        recorded(moved_out, at(11, 8)),
        recorded(late, at(11, 8)),
        recorded(content, at(10, 9)),
        recorded(cancelled, at(10, 9)),
        recorded(moved_in, at(9, 10)),
        recorded(earlier, at(9, 10)),
    ]
}

#[test]
fn rows_are_copied_into_the_card() {
    let schedule = card_schedule(1);
    let card = plain(&schedule);
    assert_eq!(card.channel_id, schedule_member().channel_id);
    assert_eq!(
        (
            card.member_name.as_str(),
            card.variant.as_ref(),
            card.photo.is_none()
        ),
        ("쿄코", None, true)
    );
    assert_eq!(
        (card.week_start, card.week_end),
        (november(9), november(15))
    );
    assert_eq!(card.extracted_at, schedule.extracted_at);
    assert!(!card.provisional);
    let mut provisional_schedule = card_schedule(1);
    provisional_schedule.provisional = true;
    assert!(plain(&provisional_schedule).provisional);
    let mut first = item(9, "21:00", Status::Planned, "잡담");
    LATE23.clone_into(&mut first.end);
    first.with = vec!["미코".to_owned()];
    "스튜디오".clone_into(&mut first.place);
    first.tags = vec!["멤버십 한정".to_owned()];
    "길어질 수 있음".clone_into(&mut first.note);
    assert_eq!(
        card.items,
        [
            first,
            item(10, LATE25, Status::Tentative, "게임"),
            item(11, "", Status::Off, "휴방"),
            item(12, "20:00", Status::Cancelled, "노래"),
            item(20, "19:00", Status::Planned, "다음 주 방송"),
        ]
    );
}

#[test]
fn the_window_moves_with_a_converted_poster() {
    let converted = |ordinal, day, start, title| {
        let mut r = row(ordinal, &spec(day, start, RowStatus::Planned, title));
        "JST".clone_into(&mut r.tz);
        "PT".clone_into(&mut r.source_zone);
        r
    };
    let mut local = row(3, &spec(12, "22:30", RowStatus::Planned, "콜라보"));
    "JST".clone_into(&mut local.tz);
    let rows = vec![
        converted(1, 10, "12:00", "잡담"),
        converted(2, 16, "11:00", "노래"),
        local,
    ];
    let mut schedule = published(9, at(9, 0), rows);
    schedule.rows_day_shift = 1;
    let card = plain(&schedule);
    assert_eq!(
        (card.week_start, card.week_end),
        (november(10), november(16))
    );
    let conv = |mut i: Item| {
        i.converted = true;
        i
    };
    assert_eq!(
        card.items,
        [
            conv(item(10, "12:00", Status::Planned, "잡담")),
            conv(item(16, "11:00", Status::Planned, "노래")),
            item(12, "22:30", Status::Planned, "콜라보"),
        ]
    );
}

#[test]
fn changed_slots_are_shown_with_their_origin() {
    let card = plain(&changed_schedule());
    assert_eq!(card.extracted_at, at(12, 7));
    assert_eq!(
        card.items,
        [
            prev(item(9, "21:30", Status::Planned, "잡담"), "20:30"),
            posted(moved(item(12, "19:30", Status::Planned, "게임"), 10)),
            item(11, "19:00", Status::Cancelled, "노래"),
            item(13, "18:00", Status::Planned, "마인크래프트"),
            moved(item(14, "02:00", Status::Planned, "심야"), 13),
            item(14, "22:00", Status::Cancelled, "ASMR"),
            posted(item(15, "17:00", Status::Planned, "콜라보")),
        ]
    );
}

#[test]
fn slots_announced_by_posts_are_marked() {
    let when = datetime!(2026-11-15 08:00 UTC);
    let rows = vec![
        row(1, &spec(12, "", RowStatus::Off, "휴방")),
        row(2, &spec(12, LATE23, RowStatus::Planned, "불러보았다 쇼츠")),
        row(3, &spec(15, LATE23, RowStatus::Planned, "게임")),
    ];
    let mut schedule = published(9, at(9, 3), rows);
    let mut off = ch(201, 1, ChangeKind::Off);
    (off.slot, off.status) = (3, Some(RowStatus::Off));
    let mut added = ch(201, 2, ChangeKind::Added);
    (added.day, added.status) = (Some(november(15)), Some(RowStatus::Tentative));
    "게릴라".clone_into(&mut added.title_ko);
    let mut confirmed = ch(202, 1, ChangeKind::Confirmed);
    (confirmed.target_post_id, confirmed.target_item) = (201, 2);
    (confirmed.start, confirmed.status) = (Some("22:15".into()), Some(RowStatus::Planned));
    schedule.changes = vec![
        recorded(off, when),
        recorded(added, when),
        recorded(confirmed, when + time::Duration::hours(1)),
    ];
    assert_eq!(
        plain(&schedule).items,
        [
            item(12, "", Status::Off, "휴방"),
            item(12, LATE23, Status::Planned, "불러보았다 쇼츠"),
            posted(item(15, LATE23, Status::Off, "휴방")),
            posted(item(15, "22:15", Status::Planned, "게릴라")),
        ]
    );
}

#[test]
fn time_changes_are_marked_by_card_day() {
    let when = datetime!(2026-11-13 09:00 UTC);
    let rows = vec![
        row(1, &spec(13, LATE23, RowStatus::Planned, "늦춘 방송")),
        row(2, &spec(13, LATE25, RowStatus::Planned, "미정 방송")),
    ];
    let mut schedule = published(8, at(9, 0), rows);
    let mut later = ch(201, 1, ChangeKind::TimeChanged);
    (later.slot, later.start) = (1, Some(LATE25.into()));
    let mut tentative = ch(201, 2, ChangeKind::Tentative);
    (tentative.slot, tentative.start, tentative.status) =
        (2, Some(String::new()), Some(RowStatus::Tentative));
    schedule.changes = vec![recorded(later, when), recorded(tentative, when)];
    assert_eq!(
        plain(&schedule).items,
        [
            prev(item(13, LATE25, Status::Planned, "늦춘 방송"), LATE23),
            prev(item(13, "", Status::Tentative, "미정 방송"), LATE25),
        ]
    );
}
