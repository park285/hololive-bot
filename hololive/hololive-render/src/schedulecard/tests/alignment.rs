use super::cases::{FALLBACK, KOYORI, KYOKO, MELA, SOPIA, TSUZURI, date};
use super::renderer;
use super::week::{day, planned, week};
use crate::draw::canvas::{Canvas, DrawnText};
use crate::schedulecard::{Card, Item, Status, variants};

fn all_theme_cards(items: &[Item]) -> Vec<(String, Card)> {
    let mut out = Vec::new();
    let channels = [
        ("fallback", FALLBACK),
        ("tsuzuri", TSUZURI),
        ("kyoko", KYOKO),
        ("sopia", SOPIA),
        ("mela", MELA),
        ("koyori", KOYORI),
    ];
    for (name, channel) in channels {
        let offered = variants(channel);
        if offered.is_empty() {
            out.push((
                name.to_owned(),
                Card {
                    channel_id: channel.to_owned(),
                    week_start: date(5),
                    week_end: date(11),
                    items: items.to_owned(),
                    ..week(Vec::new())
                },
            ));
            continue;
        }
        for variant in offered {
            out.push((
                format!("{name}-{variant}"),
                Card {
                    channel_id: channel.to_owned(),
                    variant: Some(variant.to_owned()),
                    week_start: date(5),
                    week_end: date(11),
                    items: items.to_owned(),
                    ..week(Vec::new())
                },
            ));
        }
    }
    out
}

fn slot(d: u8, start: &str, status: Status, title: &str) -> Item {
    Item {
        start: start.to_owned(),
        title: title.to_owned(),
        ..Item::new(date(d), status)
    }
}

fn mixed_time_items() -> Vec<Item> {
    vec![
        Item {
            tags: vec!["EN".to_owned()],
            ..slot(5, "20:00", Status::Planned, "첫번째일정")
        },
        slot(5, "23:30", Status::Planned, "두번째일정"),
        slot(6, "21:00", Status::Tentative, "미정일정"),
        slot(8, "19:00", Status::Cancelled, "취소일정"),
        Item {
            prev_start: "21:00".to_owned(),
            tags: vec!["JP".to_owned()],
            ..slot(8, "22:00", Status::Planned, "변경긴일정")
        },
        slot(10, "18:00", Status::Planned, "토요첫일정"),
        slot(10, "25:30", Status::Tentative, "토요심야일정"),
        Item {
            moved_from: Some(date(9)),
            ..slot(10, "", Status::Planned, "요일변경일정")
        },
        slot(11, "09:00", Status::Planned, "일요첫일정"),
        Item {
            converted: true,
            ..slot(12, "01:00", Status::Planned, "다음날연장일정")
        },
    ]
}

const EXPECTED_TITLES: [&str; 10] = [
    "첫번째일정",
    "두번째일정",
    "미정일정",
    "취소일정",
    "변경긴일정",
    "토요첫일정",
    "토요심야일정",
    "요일변경일정",
    "일요첫일정",
    "다음날연장일정",
];

fn find_text<'a>(items: &'a [DrawnText], needle: &str) -> &'a DrawnText {
    items
        .iter()
        .find(|d| d.value == needle)
        .unwrap_or_else(|| panic!("missing drawn text {needle:?}"))
}

fn kyoko_card(variant: &str, items: Vec<Item>) -> Card {
    Card {
        channel_id: KYOKO.to_owned(),
        variant: Some(variant.to_owned()),
        week_start: date(5),
        week_end: date(11),
        items,
        ..week(Vec::new())
    }
}

#[test]
fn all_themes_align_titles_across_varying_time_widths_and_tags() {
    let r = renderer();
    for (name, card) in all_theme_cards(&mixed_time_items()) {
        let draws = r.drawn_text(&card).expect("drawn text");
        let first = find_text(&draws, EXPECTED_TITLES[0]);
        for title in EXPECTED_TITLES {
            let entry = find_text(&draws, title);
            assert!(
                (entry.left - first.left).abs() < 1e-6,
                "{name}: {title:?} left={} differs from {:?} left={}",
                entry.left,
                EXPECTED_TITLES[0],
                first.left
            );
        }
        let d5_a = find_text(&draws, "첫번째일정");
        let d5_b = find_text(&draws, "두번째일정");
        assert!(d5_b.y > d5_a.y, "{name}: day 5 slot order");
        let d10_a = find_text(&draws, "토요첫일정");
        let d10_b = find_text(&draws, "토요심야일정");
        let d10_c = find_text(&draws, "요일변경일정");
        assert!(
            d10_a.y < d10_b.y && d10_b.y < d10_c.y,
            "{name}: day 10 slot order"
        );
    }
}

#[test]
fn kyoko_themes_keep_short_moved_change_aligned_without_folded_day() {
    let items = vec![
        slot(10, "18:00", Status::Planned, "기본일정"),
        Item {
            moved_from: Some(date(9)),
            ..slot(10, "", Status::Planned, "요일변경")
        },
    ];
    let r = renderer();
    for variant in variants(KYOKO) {
        let draws = r
            .drawn_text(&kyoko_card(variant, items.clone()))
            .expect("drawn text");
        let base = find_text(&draws, "기본일정");
        let moved = find_text(&draws, "요일변경");
        assert!(
            (base.left - moved.left).abs() < 1e-6,
            "kyoko-{variant}: base={} moved={}",
            base.left,
            moved.left
        );
    }
}

#[test]
fn kyoko_polished_aligns_lang_badges_across_time_widths() {
    let r = renderer();
    for variant in ["polished-light", "polished-dark"] {
        let draws = r
            .drawn_text(&kyoko_card(variant, mixed_time_items()))
            .expect("drawn text");
        let en = find_text(&draws, "EN");
        let jp = find_text(&draws, "JP");
        let changed = find_text(&draws, "21:00 → 22:00");
        let title = find_text(&draws, "변경긴일정");
        let en_mid = f64::midpoint(en.left, en.right);
        let jp_mid = f64::midpoint(jp.left, jp.right);
        assert!(
            (en_mid - jp_mid).abs() < 1e-6,
            "{variant}: EN mid={en_mid} JP mid={jp_mid}"
        );
        assert!(
            changed.right < jp.left && jp.right < title.left,
            "{variant}: changed.right={} jp=[{}, {}] title.left={}",
            changed.right,
            jp.left,
            jp.right,
            title.left
        );
    }
}

#[test]
fn kyoko_polished_ignores_off_day_lang_tags() {
    let r = renderer();
    let plain_items = vec![planned(10, "20:00", "일반일정")];
    let mut off_tagged_items = plain_items.clone();
    off_tagged_items.push(Item {
        tags: vec!["EN".to_owned()],
        ..Item::new(day(11), Status::Off)
    });
    for variant in ["polished-light", "polished-dark"] {
        let plain_card = Card {
            channel_id: KYOKO.to_owned(),
            variant: Some(variant.to_owned()),
            items: plain_items.clone(),
            ..week(Vec::new())
        };
        let off_tagged_card = Card {
            channel_id: KYOKO.to_owned(),
            variant: Some(variant.to_owned()),
            items: off_tagged_items.clone(),
            ..week(Vec::new())
        };
        let plain_x = find_text(&r.drawn_text(&plain_card).expect("plain"), "일반일정").left;
        let off_tagged_x = find_text(
            &r.drawn_text(&off_tagged_card).expect("off tagged"),
            "일반일정",
        )
        .left;
        assert!(
            (plain_x - off_tagged_x).abs() < 1e-6,
            "{variant}: off-day EN tag shifted title from {plain_x} to {off_tagged_x}"
        );
    }
}

#[test]
fn all_themes_keep_mixed_off_and_planned_titles_aligned() {
    let items = vec![
        slot(7, "", Status::Off, "휴방표시"),
        slot(7, "20:00", Status::Planned, "합방일정"),
    ];
    let r = renderer();
    for (name, card) in all_theme_cards(&items) {
        let draws = r.drawn_text(&card).expect("drawn text");
        let off = find_text(&draws, "휴방표시");
        let stream = find_text(&draws, "합방일정");
        assert!(
            (off.left - stream.left).abs() < 1e-6,
            "{name}: off={} stream={}",
            off.left,
            stream.left
        );
    }
}

#[test]
fn kyoko_original_long_changed_title_stays_aligned_without_stacking() {
    let items = vec![
        slot(8, "19:00", Status::Planned, "짧은일정"),
        Item {
            prev_start: "21:00".to_owned(),
            ..slot(
                8,
                "22:00",
                Status::Planned,
                "아주 길게 이어지는 시간 변경 방송 제목이 두 줄로 넘어가도 왼쪽으로 튀지 않아야 함",
            )
        },
    ];
    let r = renderer();
    for variant in variants(KYOKO) {
        let draws = r
            .drawn_text(&kyoko_card(variant, items.clone()))
            .expect("drawn text");
        let short = find_text(&draws, "짧은일정");
        let long_line = draws
            .iter()
            .find(|d| d.value.starts_with("아주 길게"))
            .expect("long title line");
        assert!(
            (short.left - long_line.left).abs() < 1e-6,
            "kyoko-{variant}: short={} long={}",
            short.left,
            long_line.left
        );
    }
}

#[test]
fn themes_keep_time_labels_clear_of_titles() {
    let r = renderer();
    let pairs = [
        ("20:00", "첫번째일정"),
        ("21:00 ?", "미정일정"),
        ("19:00", "취소일정"),
        ("21:00 → 22:00", "변경긴일정"),
        ("25:30 ?", "토요심야일정"),
        ("금 → 미정", "요일변경일정"),
        ("월 01:00", "다음날연장일정"),
    ];
    for (name, card) in all_theme_cards(&mixed_time_items()) {
        if name.starts_with("mela-") {
            continue;
        }
        let draws = r.drawn_text(&card).expect("drawn text");
        for (time_text, title_text) in pairs {
            let time = find_text(&draws, time_text);
            let title = find_text(&draws, title_text);
            if name == "koyori-editorial-pink" {
                assert!(
                    title.right < time.left,
                    "{name}: {title_text:?} right={} overlaps {time_text:?} left={}",
                    title.right,
                    time.left
                );
            } else {
                assert!(
                    time.right < title.left,
                    "{name}: {time_text:?} right={} overlaps {title_text:?} left={}",
                    time.right,
                    title.left
                );
            }
        }
    }
}

fn crowded_changed_items() -> Vec<Item> {
    let mut items = Vec::new();
    for d in 5..=11u8 {
        for i in 0..10u8 {
            let mut tags = vec!["콜라보".to_owned()];
            let mut prev_start = String::new();
            if d == 5 && i == 0 {
                tags.insert(0, "EN".to_owned());
            } else if d == 8 && i == 1 {
                prev_start = "08:00".to_owned();
                tags.insert(0, "JP".to_owned());
            }
            items.push(Item {
                prev_start,
                with: vec!["Sora".to_owned(), "Roboco".to_owned()],
                place: "방송 스튜디오".to_owned(),
                tags,
                ..slot(
                    d,
                    &format!("{:02}:10", 8 + i),
                    Status::Planned,
                    &format!("혼잡일정-{d}-{i}"),
                )
            });
        }
    }
    items
}

#[test]
fn crowded_changed_and_tagged_week_stays_aligned_within_budget() {
    let r = renderer();
    let items = crowded_changed_items();
    let targets = [
        (KYOKO, None, "kyoko-original"),
        (KYOKO, Some("polished-light"), "kyoko-polished-light"),
        (KYOKO, Some("polished-dark"), "kyoko-polished-dark"),
        (TSUZURI, Some("airmail-envelope"), "tsuzuri-airmail"),
        (SOPIA, Some("pastel-orbit"), "sopia-pastel"),
        (KOYORI, Some("labcoat-editorial"), "koyori-labcoat"),
        (MELA, None, "mela-original"),
    ];
    for (channel, variant, name) in targets {
        let card = Card {
            channel_id: channel.to_owned(),
            variant: variant.map(str::to_owned),
            week_start: date(5),
            week_end: date(11),
            items: items.clone(),
            ..week(Vec::new())
        };
        super::super::layout::FLOOR_MISSES.with(|misses| misses.set(0));
        let draws = r.drawn_text(&card).expect("crowded drawn text");
        assert_eq!(
            super::super::layout::FLOOR_MISSES.with(std::cell::Cell::get),
            0,
            "{name}: hit layout floor"
        );
        let first = find_text(&draws, "혼잡일정-5-0");
        for needle in [
            "혼잡일정-5-1",
            "혼잡일정-8-0",
            "혼잡일정-8-1",
            "혼잡일정-11-9",
        ] {
            let entry = find_text(&draws, needle);
            assert!(
                (entry.left - first.left).abs() < 1e-6,
                "{name}: {needle} left={} differs from first left={}",
                entry.left,
                first.left
            );
        }
    }
}

#[test]
fn off_day_title_length_does_not_shrink_other_days() {
    let r = renderer();
    let long = "개인 일정으로 인해 오늘은 방송을 쉽니다";
    let items = [
        Item {
            prev_start: "21:00".to_owned(),
            tags: vec!["EN".to_owned()],
            ..slot(5, "22:00", Status::Planned, "방송제목")
        },
        Item::new(date(6), Status::Off),
    ];
    for (name, mut card) in all_theme_cards(&items) {
        let before = r.drawn_text(&card).expect("short off day");
        card.items[1].title = long.to_owned();
        let after = r.drawn_text(&card).expect("long off day");
        let first = find_text(&before, "방송제목");
        let second = find_text(&after, "방송제목");
        assert!(
            (first.left - second.left).abs() < 1e-6 && (first.right - second.right).abs() < 1e-6,
            "{name}: other day changed from {first:?} to {second:?}"
        );
        if card.channel_id == KYOKO {
            assert!(
                find_text(&after, long).right <= Canvas::CARD_WIDTH,
                "{name}"
            );
        }
    }
}

#[test]
fn tsuzuri_default_off_title_lines_up_with_streams_on_the_same_day() {
    let r = renderer();
    for variant in variants(TSUZURI) {
        let card = Card {
            channel_id: TSUZURI.to_owned(),
            variant: Some(variant.to_owned()),
            ..week(vec![
                Item {
                    highlight: true,
                    ..Item::new(day(10), Status::Off)
                },
                planned(10, "22:00", "방송제목"),
            ])
        };
        let draws = r.drawn_text(&card).expect("mixed off day");
        let off = find_text(&draws, "휴방");
        let stream = find_text(&draws, "방송제목");
        assert!(
            (off.left - stream.left).abs() < 1e-6,
            "{variant}: off={} stream={}",
            off.left,
            stream.left
        );
    }
}
