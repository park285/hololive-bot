use super::fixture::{date, row, utc, week};
use super::posts::retitle;
use crate::scheduleposter::{
    Change, ChangeKind, Error, ImageType, OFFICIAL_POST_HEAD, PublishedSchedule, RowStatus, Week,
    apply_changes, normalize_day_time, post_url, sniff_image, split_attached_photo, valid_memo,
    validate_changes, validate_rows, watch_url,
};
use std::assert_matches;

fn change(post_id: i64, kind: ChangeKind, slot: i32) -> Change {
    let mut change = Change::new(post_id, 1, kind);
    change.slot = slot;
    change.posted_at = Some(utc("2026-11-10", u8::try_from(post_id % 24).expect("hour")));
    change
}

fn numbered<const N: usize>(
    rows: [crate::scheduleposter::Row; N],
) -> [crate::scheduleposter::Row; N] {
    let mut ordinal = 0;
    rows.map(|mut row| {
        ordinal += 1;
        row.ordinal = ordinal;
        row
    })
}

fn assert_invalid(result: &Result<(), Error>) {
    assert_matches!(
        result,
        Err(Error::Invalid(_)),
        "expected an invalid error, got {result:?}"
    );
}

#[test]
fn day_times_past_midnight_roll_into_the_next_day() {
    let day = date("2026-11-09");
    assert_eq!(
        normalize_day_time(day, "25:30"),
        (date("2026-11-10"), "01:30".to_owned())
    );
    assert_eq!(normalize_day_time(day, "9:05"), (day, "09:05".to_owned()));
    assert_eq!(normalize_day_time(day, "30:00"), (day, "30:00".to_owned()));
    assert_eq!(normalize_day_time(day, ""), (day, String::new()));
    let last = date("9999-12-31");
    assert_eq!(
        normalize_day_time(last, "24:30"),
        (last, "24:30".to_owned())
    );
}

#[test]
fn attached_photo_lines_split_off_the_post_body() {
    let split = |body: &str| split_attached_photo(body);
    assert_eq!(
        split("告知\n\nAttached photo: https://x/a.jpg"),
        ("告知".to_owned(), "https://x/a.jpg".to_owned())
    );
    assert_eq!(
        split("告知\n\nAttached photo: https://x/a.jpg\n\n続き"),
        ("告知\n\n続き".to_owned(), "https://x/a.jpg".to_owned())
    );
    let spaced = "告知\n\nAttached photo: a b";
    assert_eq!(split(spaced), (spaced.to_owned(), String::new()));
    assert_eq!(split("告知"), ("告知".to_owned(), String::new()));
    assert_eq!(post_url(42, "告知"), "https://x.com/i/status/42");
}

#[test]
fn official_posts_link_to_their_video_and_others_to_x() {
    let official =
        format!("{OFFICIAL_POST_HEAD}https://www.youtube.com/watch?v=VCUUUBdtlG4\n\nOfficial");
    assert_eq!(
        post_url(42, &official),
        "https://www.youtube.com/watch?v=VCUUUBdtlG4"
    );
    for body in [
        format!("{OFFICIAL_POST_HEAD}https://www.youtube.com/watch?v=short"),
        format!("{OFFICIAL_POST_HEAD}https://evil.example/watch?v=VCUUUBdtlG4"),
        format!("x {OFFICIAL_POST_HEAD}https://www.youtube.com/watch?v=VCUUUBdtlG4"),
    ] {
        assert_eq!(post_url(42, &body), "https://x.com/i/status/42", "{body}");
    }
    assert_eq!(
        watch_url("VCUUUBdtlG4").as_deref(),
        Some("https://www.youtube.com/watch?v=VCUUUBdtlG4")
    );
    assert_eq!(watch_url("VCUUUBdtl/4"), None);
}

#[test]
fn changes_apply_in_posting_order_onto_their_slots() {
    let rows = numbered([row("2026-11-10", "잡담"), row("2026-11-11", "노래")]);
    let mut retime = change(3, ChangeKind::TimeChanged, 1);
    retime.start = Some("22:00".to_owned());
    let mut off = change(4, ChangeKind::Off, 2);
    off.status = Some(RowStatus::Off);
    let mut added = change(5, ChangeKind::Added, 0);
    (added.day, added.start, added.status) = (
        Some(date("2026-11-12")),
        Some("20:00".to_owned()),
        Some(RowStatus::Planned),
    );
    let mut rejected = change(6, ChangeKind::Rejected, 1);
    rejected.reason = "unclear".to_owned();
    let slots = apply_changes(&rows, &[added, rejected, off, retime]);

    let summary: Vec<_> = slots
        .iter()
        .map(|slot| {
            (
                slot.number,
                slot.added_post_id,
                slot.row.start.as_str(),
                slot.row.end.as_str(),
                slot.row.status,
                slot.row.title_ko.as_str(),
                slot.time_changed,
                slot.steps.len(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            (1, 0, "22:00", "", RowStatus::Planned, "잡담", true, 1),
            (2, 0, "21:00", "", RowStatus::Off, "휴방", false, 1),
            (3, 5, "20:00", "", RowStatus::Planned, "방송", false, 1),
        ]
    );
}

#[test]
fn repeated_content_uses_the_current_slot_and_keeps_real_reversions() {
    type Edit = fn(&mut Change);

    let rows = numbered([row("2026-11-10", "잡담")]);
    let mut prior = change(3, ChangeKind::ContentChanged, 1);
    prior.title_ko = "합방".to_owned();
    prior.with_ko = vec!["로보코".to_owned()];
    prior.place_ko = "게스트 채널".to_owned();
    prior.tags_ko = vec!["게임".to_owned()];
    prior.note_ko = "후반 참여".to_owned();
    let mut repeat = prior.clone();
    repeat.post_id = 4;
    repeat.text = "コラボ再告知".to_owned();
    repeat.with_ko = vec!["로보코\u{200b}".to_owned()];
    repeat.place_ko = "게스트  채널".to_owned();
    repeat.doubt_ko = "표기 확인".to_owned();
    let mut result = retitle(4, "합방");
    let prior = [prior];
    result.changes = vec![repeat.clone()];
    result.resolve_content_changes(&rows, &prior);
    validate_changes(&result.changes).expect("valid same");
    assert_eq!(result.changes[0].kind, ChangeKind::Same);
    assert_eq!(result.changes[0].doubt_ko, "표기 확인");
    let before = apply_changes(&rows, &prior);
    let mut history = prior.to_vec();
    history.extend(result.changes);
    assert_eq!(apply_changes(&rows, &history), before);

    let edits: [Edit; 5] = [
        |c| c.title_ko = "잡담".to_owned(),
        |c| c.with_ko.clear(),
        |c| c.place_ko.clear(),
        |c| c.tags_ko.clear(),
        |c| c.note_ko.clear(),
    ];
    for edit in edits {
        let mut changed = repeat.clone();
        edit(&mut changed);
        changed.day = Some(rows[0].day);
        changed.start = Some(rows[0].start.clone());
        changed.status = Some(rows[0].status);
        result.changes = vec![changed];
        result.resolve_content_changes(&rows, &prior);
        let actual = &result.changes[0];
        assert_eq!(actual.kind, ChangeKind::ContentChanged, "{actual:?}");
        assert_eq!(
            (actual.day, &actual.start, actual.status),
            (None, &None, None)
        );
    }
    let mut reverted = retitle(5, "잡담");
    reverted.resolve_content_changes(&rows, &prior);
    assert_eq!(reverted.changes[0].kind, ChangeKind::ContentChanged);
}

#[test]
fn reordered_with_and_tags_resolve_to_same() {
    let rows = numbered([row("2026-11-10", "잡담")]);
    let mut prior = change(3, ChangeKind::ContentChanged, 1);
    prior.title_ko = "합방".to_owned();
    prior.with_ko = vec!["라덴".to_owned(), "미코".to_owned()];
    prior.tags_ko = vec!["게임".to_owned(), "합방".to_owned()];
    let mut reordered = prior.clone();
    reordered.post_id = 4;
    reordered.with_ko = vec!["미코".to_owned(), "라덴".to_owned()];
    reordered.tags_ko = vec!["합방".to_owned(), "게임".to_owned()];
    let mut result = retitle(4, "합방");
    result.changes = vec![reordered];
    result.resolve_content_changes(&rows, std::slice::from_ref(&prior));
    validate_changes(&result.changes).expect("valid same");
    assert_eq!(result.changes[0].kind, ChangeKind::Same);
}

#[test]
fn a_mixed_post_only_marks_the_slots_it_changes() {
    let rows = numbered([row("2026-11-10", "잡담")]);
    let mut added = change(3, ChangeKind::Added, 0);
    added.day = Some(date("2026-11-11"));
    added.start = Some("20:00".to_owned());
    added.status = Some(RowStatus::Planned);
    added.title_ko = "합방".to_owned();
    let mut result = retitle(4, "합방");
    let repeat = &mut result.changes[0];
    repeat.slot = 0;
    repeat.target_post_id = 3;
    repeat.target_item = 1;
    repeat.start = added.start.clone();
    let mut moved = change(4, ChangeKind::TimeChanged, 1);
    moved.item = 2;
    moved.title_ko = "잡담".to_owned();
    moved.start = Some("22:00".to_owned());
    result.changes.push(moved);
    result.resolve_content_changes(&rows, std::slice::from_ref(&added));
    validate_changes(&result.changes).expect("valid mixed changes");
    assert_eq!(result.changes[0].kind, ChangeKind::Same);
    assert_eq!(result.changes[1].kind, ChangeKind::TimeChanged);
    let mut history = vec![added];
    history.extend(result.changes);
    let slots = apply_changes(&rows, &history);
    assert_eq!(slots[0].row.start, "22:00");
    assert_eq!(slots[1].steps.len(), 1);
}

#[test]
fn moved_out_cancels_the_slot_and_a_later_same_keeps_values_without_a_step() {
    let rows = numbered([row("2026-11-10", "잡담")]);
    let mut moved = change(3, ChangeKind::MovedOut, 1);
    moved.day = Some(date("2026-11-13"));
    let slots = apply_changes(&rows, std::slice::from_ref(&moved));
    assert_eq!(slots[0].row.status, RowStatus::Cancelled);
    assert_eq!(slots[0].moved_to, Some(date("2026-11-13")));

    let mut same = change(4, ChangeKind::Same, 1);
    same.status = Some(RowStatus::Planned);
    let slots = apply_changes(&rows, &[same, moved]);
    assert_eq!(slots[0].row.status, RowStatus::Planned);
    assert_eq!(slots[0].moved_to, None);
    assert_eq!(slots[0].steps.len(), 1);
}

#[test]
fn change_validation_rejects_invalid_changes() {
    let mut rejected = change(3, ChangeKind::Rejected, 1);
    assert_invalid(&validate_changes(std::slice::from_ref(&rejected)));
    rejected.reason = "unclear".to_owned();
    assert_eq!(
        validate_changes(std::slice::from_ref(&rejected)).ok(),
        Some(())
    );
    assert_invalid(&validate_changes(&[rejected.clone(), rejected]));
    assert_invalid(&validate_changes(&[change(3, ChangeKind::Moved, 0)]));
    assert_invalid(&validate_changes(&[change(3, ChangeKind::Added, 0)]));
    let mut late = change(3, ChangeKind::TimeChanged, 1);
    late.start = Some("30:00".to_owned());
    assert_invalid(&validate_changes(&[late]));
}

#[test]
fn row_validation_rejects_invalid_rows() {
    assert_invalid(&validate_rows(&[]));
    let mut untitled = row("2026-11-10", "");
    assert_invalid(&validate_rows(std::slice::from_ref(&untitled)));
    untitled.title_ko = "잡담".to_owned();
    untitled.end = "7".to_owned();
    assert_invalid(&validate_rows(&[untitled]));
    let mut nul = row("2026-11-10", "잡담");
    nul.badges = vec!["a\0".to_owned()];
    assert_invalid(&validate_rows(&[nul]));
}

#[test]
fn memos_allow_newlines_but_no_other_controls_up_to_4000_chars() {
    assert!(valid_memo("홀로라이브\n번역"));
    assert!(!valid_memo("tab\there"));
    assert!(valid_memo(&"가".repeat(4000)));
    assert!(!valid_memo(&"가".repeat(4001)));
}

#[test]
fn only_jpeg_png_and_webp_images_are_accepted() {
    let sniff = |data: &[u8]| sniff_image(data.to_vec()).map(|image| image.mime);
    assert_eq!(sniff(b"\xff\xd8\xff\xe0rest").ok(), Some(ImageType::Jpeg));
    assert_eq!(sniff(b"\x89PNG\r\n\x1a\nrest").ok(), Some(ImageType::Png));
    assert_eq!(
        sniff(b"RIFF\x00\x00\x00\x00WEBPVP8 ").ok(),
        Some(ImageType::Webp)
    );
    assert_matches!(sniff(b"GIF89a"), Err(Error::UnsupportedImage));
    assert_matches!(sniff(b""), Err(Error::UnsupportedImage));
}

#[test]
fn weeks_span_at_most_seven_days() {
    assert_eq!(week("2026-11-09", "2026-11-15").end(), date("2026-11-15"));
    assert!(Week::new(date("2026-11-09"), date("2026-11-09")).is_ok());
    assert_matches!(
        Week::new(date("2026-11-09"), date("2026-11-16")),
        Err(Error::InvalidWeek)
    );
    assert_matches!(
        Week::new(date("2026-11-09"), date("2026-11-08")),
        Err(Error::InvalidWeek)
    );
}

#[test]
fn a_schedule_is_updated_by_row_edits_and_applied_changes_only() {
    let mut edited = row("2026-11-10", "잡담");
    edited.edited_at = Some(utc("2026-11-11", 1));
    let mut applied = change(3, ChangeKind::TimeChanged, 1);
    applied.recorded_at = Some(utc("2026-11-11", 5));
    let mut same = change(4, ChangeKind::Same, 1);
    same.recorded_at = Some(utc("2026-11-12", 5));
    let schedule = PublishedSchedule {
        poster_id: 101,
        week: week("2026-11-09", "2026-11-15"),
        extracted_at: utc("2026-11-10", 0),
        posted_at: utc("2026-11-09", 3),
        rows_pending: false,
        rows_day_shift: 0,
        provisional: false,
        rows: vec![edited],
        changes: vec![applied, same],
    };
    assert_eq!(schedule.updated_at(), utc("2026-11-11", 5));
}
