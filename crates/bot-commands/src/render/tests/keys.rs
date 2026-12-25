use hololive_model::contracts::alarm::CelebrationKind;
use hololive_render_calendar::{PageKind, Theme};
use hololive_store::member::{CalendarEntry, Member};

use super::support::{card_schedule, entry, member, schedule_member};
use crate::render::calendar::{CalendarKey, CalendarMonth, hash_entries, unique_photo_urls};
use crate::render::photos::thumbnail_url;
use crate::render::record;
use crate::render::schedule::{RENDER_REVISION, ScheduleKey};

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
        "bot:calendar:album:v12:2026-03:birthday:prism_daylight"
    );
    let stage = CalendarKey::new(month(987, 11), PageKind::Anniversary, Theme::POOL[6], &[]);
    assert_eq!(
        stage.album_key(),
        "bot:calendar:album:v12:0987-11:anniversary:holo_stage"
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
    ScheduleKey {
        poster_id: 42,
        extracted_at_ns: 1_700_000_000_123_456_789,
        changed_at_ns: 5,
        edited_at_ns: -7,
        changes: 2,
        provisional: false,
        variant: "kyoko-night".to_owned(),
        member_name: "페코 \"q\"\n\t\u{1}\u{7f}\u{85}é".to_owned(),
        photo: "https://yt3.ggpht.com/a=s88".to_owned(),
        highlight: String::new(),
    }
}

#[test]
fn schedule_key_text_quotes_free_text_fields() {
    let key = sample_confirmed_key();
    let text = r#"42:1700000000123456789:5:-7:2:"kyoko-night":"페코 \"q\"\n\t\u{1}\u{7f}\u{85}é":"https://yt3.ggpht.com/a=s88""#;
    assert_eq!(key.text(), text);
    let key = key.with_highlight("3,11".to_owned());
    assert_eq!(key.text(), format!("{text}:highlight=3,11"));
    let (shared, hash) = key.shared();
    assert_eq!(shared, "bot:schedule:card:v12:42:kyoko-night");
    assert_eq!(hash, record::content_hash(RENDER_REVISION, &key.text()));
    assert_eq!(key.content_version(), 1_700_000_000_123_456_789);
}

#[test]
fn schedule_key_fields_cannot_bleed_into_each_other() {
    let split = |variant: &str, name: &str| {
        let mut key = sample_confirmed_key();
        variant.clone_into(&mut key.variant);
        name.clone_into(&mut key.member_name);
        key
    };
    assert_ne!(split("a\":\"b", "c").text(), split("a", "b\":\"c").text());
}

#[test]
fn provisional_schedule_keys_preserve_card_namespace_and_distinguish_text() {
    let member = schedule_member();
    let official_sched = card_schedule(1);
    let mut provisional_sched = card_schedule(1);
    provisional_sched.provisional = true;
    let official = ScheduleKey::new(&member, &official_sched, "pastel-orbit");
    let provisional = ScheduleKey::new(&member, &provisional_sched, "pastel-orbit");
    assert_eq!(official.shared().0, provisional.shared().0);
    assert_eq!(
        provisional.shared().0,
        "bot:schedule:card:v12:1:pastel-orbit"
    );
    assert_eq!(
        provisional.text(),
        format!("{}:provisional", official.text())
    );
    assert_ne!(official.shared().1, provisional.shared().1);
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
