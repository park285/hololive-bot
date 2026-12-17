use std::cmp::Ordering;
use std::fmt::Write as _;

use time::{Date, Duration};

use crate::bot::collectedschedule::CollectedSchedule;
use crate::scheduleposter::{PublishedSchedule, Row, RowStatus, Slot};

pub fn format_schedule_text(member_name: &str, schedule: &PublishedSchedule) -> String {
    let slots = schedule.slots();
    let mut ordered: Vec<&Slot> = slots.iter().collect();
    ordered.sort_by(|left, right| {
        left.row
            .day
            .cmp(&right.row.day)
            .then_with(|| cmp_clock(&left.row.start, &right.row.start))
    });
    let shift = Duration::days(i64::from(schedule.rows_day_shift));
    let start = schedule.week.start() + shift;
    let end = schedule.week.end() + shift;
    let mut out = format!("{member_name} 일정표 · {start} ~ {end}\n");
    let mut current_day: Option<Date> = None;
    for slot in ordered {
        if current_day != Some(slot.row.day) {
            current_day = Some(slot.row.day);
            let _ = writeln!(out, "\n{}", slot.row.day);
        }
        write_schedule_slot(&mut out, slot);
    }
    out
}

pub fn format_collected_schedule_text(member_name: &str, schedule: &CollectedSchedule) -> String {
    let mut ordered: Vec<&Row> = schedule.rows.iter().collect();
    ordered.sort_by(|left, right| {
        left.day
            .cmp(&right.day)
            .then_with(|| cmp_clock(&left.start, &right.start))
    });
    let start = schedule.week.start();
    let end = schedule.week.end();
    let mut out = format!(
        "{member_name} 수집 일정 · {start} ~ {end}\n(확정 스케쥴표 미등록 · 수집된 방송 기준)\n"
    );
    let mut current_day: Option<Date> = None;
    for row in ordered {
        if current_day != Some(row.day) {
            current_day = Some(row.day);
            let _ = writeln!(out, "\n{}", row.day);
        }
        write_row_heading(&mut out, row);
        write_row_details(&mut out, row);
    }
    out
}

fn clock_bytes(clock: &str) -> impl Iterator<Item = u8> + '_ {
    let bytes = clock.as_bytes();
    let (head, tail): (&[u8], &[u8]) = match bytes.len() {
        0 => (b"99:99", b""),
        4 => (b"0", bytes),
        _ => (bytes, b""),
    };
    head.iter().chain(tail.iter()).copied()
}

fn cmp_clock(left: &str, right: &str) -> Ordering {
    clock_bytes(left).cmp(clock_bytes(right))
}

fn write_schedule_slot(out: &mut String, slot: &Slot) {
    write_row_heading(out, &slot.row);
    if slot.time_changed
        && let Some(orig_day) = slot.orig_day
    {
        let _ = writeln!(out, "  변경 전: {orig_day} {}", slot.orig_start);
    }
    if let Some(moved_to) = slot.moved_to {
        let _ = writeln!(out, "  이동: {moved_to}");
    }
    write_row_details(out, &slot.row);
}

fn write_row_heading(out: &mut String, row: &Row) {
    let mut clock = if row.start.is_empty() {
        "시각 미정".to_owned()
    } else {
        row.start.clone()
    };
    if !row.end.is_empty() {
        clock.push('–');
        clock.push_str(&row.end);
    }
    let suffix = match row.status {
        RowStatus::Tentative => " · 미확정",
        RowStatus::Cancelled => " · 취소",
        RowStatus::Off => " · 휴방",
        RowStatus::Planned => "",
    };
    clock.push_str(suffix);
    let _ = writeln!(out, "{clock}  {}", row.title_ko);
}

fn write_row_details(out: &mut String, row: &Row) {
    if !row.with_ko.is_empty() {
        let _ = writeln!(out, "  함께: {}", row.with_ko.join(", "));
    }
    if !row.place_ko.is_empty() {
        let _ = writeln!(out, "  장소: {}", row.place_ko);
    }
    if !row.tags_ko.is_empty() {
        let _ = writeln!(out, "  태그: {}", row.tags_ko.join(", "));
    }
    if !row.note_ko.is_empty() {
        let _ = writeln!(out, "  비고: {}", row.note_ko);
    }
}
