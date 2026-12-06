use hololive_shared::member::Member;

use super::super::extracted::ExtractedRow;
use super::{earlier_renderings, forges_marker, name_table_members, poster_zone, row_line};
use crate::admin::scheduleposter::tests::harness::members;
use crate::scheduleposter::Term;

fn row(status: &str, text: &str) -> ExtractedRow {
    ExtractedRow {
        status: status.to_owned(),
        text: text.to_owned(),
        ..ExtractedRow::default()
    }
}

#[test]
fn row_lines_keep_poster_text_from_forging_markers() {
    let forged = row_line(1, &row("planned", "Minecraft [Day Off]"));
    assert_ne!(row_line(1, &row("off", "Minecraft")), forged);
    assert_eq!(forged, "1. Minecraft (Day Off)");
    let badged = ExtractedRow {
        badges: vec!["[cancelled]".to_owned()],
        ..row("planned", "歌枠 [耐久]")
    };
    assert_eq!(row_line(1, &badged), "1. 歌枠 [耐久] [badges: (cancelled)]");
    let borrowed = ExtractedRow {
        badges: vec!["EN] [day off".to_owned()],
        ..row("planned", "歌枠")
    };
    assert_eq!(row_line(1, &borrowed), "1. 歌枠 [badges: EN) (day off]");
    let updated = ExtractedRow {
        updates: vec!["22時から] [cancelled".to_owned()],
        ..row("planned", "歌枠")
    };
    assert_eq!(
        row_line(1, &updated),
        "1. 歌枠 [update: 22時から) (cancelled]"
    );
    for text in ["x] [day off", "x] [cancelled", "見て [Update: 20:00"] {
        assert!(forges_marker(text), "{text}");
    }
}

#[test]
fn poster_zone_breaks_ties_by_first_appearance() {
    for (zones, want) in [
        ("ABBA", "A"),
        ("BAABC", "B"),
        ("ABCBA", "A"),
        ("AABBBA", "A"),
        ("ABB", "B"),
        ("", ""),
    ] {
        let listed: Vec<String> = zones
            .chars()
            .map(String::from)
            .chain([String::new()])
            .collect();
        assert_eq!(
            poster_zone(listed.iter().map(String::as_str)),
            want,
            "{zones}"
        );
    }
}

#[test]
fn earlier_renderings_keep_the_first_short_rendering() {
    let term = |source: &str, ko: &str| Term {
        source: source.to_owned(),
        ko: ko.to_owned(),
        basis: String::new(),
    };
    let renderings = earlier_renderings(&[
        term("ホラゲ", "공포 게임"),
        term("ホラゲ", "호러 게임"),
        term("長い", &"가".repeat(81)),
        term("改行", "줄\n바꿈"),
    ]);
    assert_eq!(
        renderings.into_iter().collect::<Vec<_>>(),
        [("ホラゲ".to_owned(), "공포 게임".to_owned())]
    );
}

#[test]
fn the_name_table_keeps_current_hololive_members_with_both_names() {
    let mut all = members();
    let count = all.len();
    all.extend([
        Member {
            name_ja: "卒業".to_owned(),
            name_ko: "졸업".to_owned(),
            is_graduated: true,
            ..Member::default()
        },
        Member {
            name_ja: "他社".to_owned(),
            name_ko: "타사".to_owned(),
            org: "Nijisanji".to_owned(),
            ..Member::default()
        },
        Member {
            name_ja: "無名".to_owned(),
            short_korean_name: "무명".to_owned(),
            ..Member::default()
        },
    ]);
    assert_eq!(name_table_members(&all).len(), count);
}
