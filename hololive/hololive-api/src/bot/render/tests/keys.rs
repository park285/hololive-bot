use hololive_render::calendar::{PageKind, Theme};
use hololive_shared::contracts::alarm::CelebrationKind;
use hololive_shared::member::{CalendarEntry, Member};
use hololive_shared::sha256::sha256;

use super::support::{card_schedule, entry, member, schedule_member};
use crate::bot::collectedschedule::CollectedSchedule;
use crate::bot::render::calendar::{CalendarKey, CalendarMonth, hash_entries, unique_photo_urls};
use crate::bot::render::photos::thumbnail_url;
use crate::bot::render::schedule::ScheduleKey;
use crate::scheduleposter::{Row, RowStatus, Week};

const fn month(year: i32, month: u8) -> CalendarMonth {
    CalendarMonth { year, month }
}

fn pekora() -> Member {
    Member {
        id: 7,
        channel_id: "UC_a".to_owned(),
        name: "Pekora".to_owned(),
        name_ko: "페코라".to_owned(),
        short_korean_name: "페코".to_owned(),
        photo: "https://yt3.ggpht.com/x=s88".to_owned(),
        units: vec!["3기생".to_owned(), "x".to_owned()],
        ..Member::default()
    }
}

#[test]
fn calendar_entry_hashes_are_stable() {
    assert_eq!(
        hash_entries(month(2026, 1), PageKind::Empty, &[]),
        "851c64f331d27053995b962d9ff5608e569538051f3b103fbea966754ebf7327"
    );
    let one = [CalendarEntry {
        kind: CelebrationKind::Birthday,
        member: pekora(),
        day: 12,
        ordinal: 0,
    }];
    assert_eq!(
        hash_entries(month(2025, 12), PageKind::Birthday, &one),
        "822c42edd9d3edd55d5be6420d302e608b2d13c8507d5b0cfa294a355182a696"
    );
    let negative = [CalendarEntry {
        kind: CelebrationKind::Anniversary,
        member: Member {
            id: -1,
            ..Member::default()
        },
        day: -3,
        ordinal: -2,
    }];
    assert_eq!(
        hash_entries(month(2025, 3), PageKind::Anniversary, &negative),
        "cc0a3c69f33efdbbda868c0a1dc4c4fe7f97b72e70ca2e7bfa03dfde5f6f3fe7"
    );
}

#[test]
fn calendar_album_keys_follow_the_documented_format() {
    let birthday = CalendarKey::new(
        month(2026, 3),
        PageKind::Birthday,
        Theme::PrismDaylight,
        &[],
    );
    assert_eq!(
        birthday.album_key(),
        "bot:calendar:album:v11:2026-03:birthday:prism_daylight"
    );
    let stage = CalendarKey::new(month(987, 11), PageKind::Anniversary, Theme::POOL[6], &[]);
    assert_eq!(
        stage.album_key(),
        "bot:calendar:album:v11:0987-11:anniversary:holo_stage"
    );
    let names: Vec<&str> = Theme::POOL.iter().map(|t| t.as_str()).collect();
    assert_eq!(
        names,
        [
            "prism_daylight",
            "shirokami_risograph",
            "sakura_sora_press",
            "museum_archive",
            "cream_bromide",
            "kurokami_risograph",
            "holo_stage"
        ]
    );
}

#[test]
fn calendar_keys_distinguish_delimiters_month_year_and_theme() {
    let with = |channel: &str, name: &str| {
        let mut m = member(7, channel, name);
        m.name_ko = "ko".to_owned();
        m.short_korean_name = "short".to_owned();
        m.photo = "photo".to_owned();
        vec![entry(CelebrationKind::Birthday, 1, m)]
    };
    let left = with("chan|alpha", "name");
    let right = with("chan", "alpha|name");
    let base = CalendarKey::new(
        month(2026, 6),
        PageKind::Birthday,
        Theme::PrismDaylight,
        &left,
    );
    let others = [
        CalendarKey::new(
            month(2026, 6),
            PageKind::Birthday,
            Theme::PrismDaylight,
            &right,
        ),
        CalendarKey::new(
            month(2026, 7),
            PageKind::Birthday,
            Theme::PrismDaylight,
            &left,
        ),
        CalendarKey::new(
            month(2027, 6),
            PageKind::Birthday,
            Theme::PrismDaylight,
            &left,
        ),
        CalendarKey::new(
            month(2026, 6),
            PageKind::Birthday,
            Theme::KurokamiRisograph,
            &left,
        ),
    ];
    assert!(others.iter().all(|other| *other != base));
}

#[test]
fn unique_photo_urls_skip_blanks_and_duplicates_and_report_truncation() {
    let with = |photo: &str| {
        let m = Member {
            photo: photo.to_owned(),
            ..Member::default()
        };
        entry(CelebrationKind::Birthday, 1, m)
    };
    let entries = [with("a"), with(""), with("a"), with("b"), with("c")];
    assert_eq!(
        unique_photo_urls(&entries, 3),
        (vec!["a".into(), "b".into(), "c".into()], false)
    );
    assert_eq!(
        unique_photo_urls(&entries, 2),
        (vec!["a".into(), "b".into()], true)
    );
    let trailing = [with("a"), with("b"), with("a"), with("")];
    assert!(!unique_photo_urls(&trailing, 2).1);
}

fn sample_confirmed_key() -> ScheduleKey {
    ScheduleKey::Confirmed(crate::bot::render::schedule::ConfirmedKey {
        poster_id: 42,
        extracted_at_ns: 1_700_000_000_123_456_789,
        changed_at_ns: 5,
        edited_at_ns: -7,
        changes: 2,
        variant: "kyoko-night".to_owned(),
        member_name: "페코 \"q\"\n\t\u{1}\u{7f}\u{85}é".to_owned(),
        photo: "https://yt3.ggpht.com/a=s88".to_owned(),
        highlight: String::new(),
    })
}

#[test]
fn schedule_key_text_quotes_free_text_fields() {
    let key = sample_confirmed_key();
    let text = r#"42:1700000000123456789:5:-7:2:"kyoko-night":"페코 \"q\"\n\t\u{1}\u{7f}\u{85}é":"https://yt3.ggpht.com/a=s88""#;
    assert_eq!(key.text(), text);
    let key = key.with_highlight("3,11".to_owned());
    assert_eq!(key.text(), format!("{text}:highlight=3,11"));
    let (shared, hash) = key.shared();
    assert_eq!(shared, "bot:schedule:card:v9:42:kyoko-night");
    assert_eq!(hash, sha256(key.text().as_bytes()));
    assert_eq!(
        key.confirmed_content_version(),
        Some(1_700_000_000_123_456_789)
    );
}

#[test]
fn schedule_key_fields_cannot_bleed_into_each_other() {
    let split = |variant: &str, name: &str| {
        let ScheduleKey::Confirmed(mut inner) = sample_confirmed_key() else {
            panic!("expected confirmed key");
        };
        variant.clone_into(&mut inner.variant);
        name.clone_into(&mut inner.member_name);
        ScheduleKey::Confirmed(inner)
    };
    assert_ne!(split("a\":\"b", "c").text(), split("a", "b\":\"c").text());
}

#[test]
fn collected_schedule_keys_isolate_namespace_and_track_rows() {
    let monday = time::macros::date!(2026 - 11 - 09);
    let sunday = time::macros::date!(2026 - 11 - 15);
    let mut row = Row::new(monday, RowStatus::Planned, "src");
    row.start = "20:00".to_owned();
    row.title_ko = "잡담".to_owned();
    let base_sched = CollectedSchedule {
        channel_id: "UC-sopia".to_owned(),
        week: Week::new(monday, sunday).expect("week"),
        collected_at: time::macros::datetime!(2026-11-10 03:00 UTC),
        rows: vec![row],
    };
    let member = schedule_member();
    let base = ScheduleKey::collected(&member, &base_sched, "pastel-orbit");
    let (shared, hash) = base.shared();
    assert_eq!(
        (
            shared.as_str(),
            hash,
            base.text().starts_with("collected:"),
            base.confirmed_content_version(),
        ),
        (
            "bot:schedule:collected:v1:UC-sopia:2026-11-09:pastel-orbit",
            sha256(base.text().as_bytes()),
            true,
            None,
        )
    );

    let mut changed = base_sched;
    changed.rows[0].title_ko = "게임".to_owned();
    let changed_key = ScheduleKey::collected(&member, &changed, "pastel-orbit");
    assert_ne!(changed_key.text(), base.text());
    assert_ne!(changed_key.shared().1, hash);

    let confirmed = ScheduleKey::new(&member, &card_schedule(1), "pastel-orbit");
    assert_ne!(confirmed.shared().0, shared);
    assert_ne!(confirmed.text(), base.text());
}

#[test]
fn schedule_keys_change_with_rows_names_and_photos() {
    let schedule = card_schedule(1);
    let base = ScheduleKey::new(&schedule_member(), &schedule, "");
    let mut renamed = schedule_member();
    "쿄코쨩".clone_into(&mut renamed.short_korean_name);
    let mut photo = schedule_member();
    "https://yt3.ggpht.com/p=s88".clone_into(&mut photo.photo);
    let mut later = card_schedule(1);
    later.extracted_at += time::Duration::minutes(1);
    for other in [
        ScheduleKey::new(&renamed, &schedule, ""),
        ScheduleKey::new(&photo, &schedule, ""),
        ScheduleKey::new(&schedule_member(), &later, ""),
        ScheduleKey::new(&schedule_member(), &schedule, "polished-dark"),
    ] {
        assert_ne!(other.text(), base.text());
    }
}

#[test]
fn thumbnail_urls_match_go() {
    assert_eq!(
        thumbnail_url("https://yt3.ggpht.com/abc=s88-c-k", 1024),
        "https://yt3.ggpht.com/abc=s1024-c-k-c0x00ffffff-no-rj"
    );
    assert_eq!(
        thumbnail_url("https://yt3.ggpht.com/abc", 1024),
        "https://yt3.ggpht.com/abc"
    );
    assert_eq!(
        thumbnail_url("https://x/a=sb=s2", 1024),
        "https://x/a=s1024-c-k-c0x00ffffff-no-rj"
    );
}
