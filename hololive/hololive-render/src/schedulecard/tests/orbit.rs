use time::Duration;

use super::cases;
use super::week::{planned, week};
use crate::draw::text::{Fallback, FontSet, Fonts};
use crate::schedulecard::layout::TimeKind;
use crate::schedulecard::orbit_layout::{
    BOTTOM, CLOCK_TEXT, DETAIL_TEXT, Group, Page, RIGHT, Row, TITLE_TEXT, TITLE_X, TOP, layout,
    pieces, wrap,
};
use crate::schedulecard::prepare::prepare_week;
use crate::schedulecard::{Card, Item, RenderError, Status, Template};

fn check_widths(f: &Fonts<'_>, r: &Row) {
    for (j, line) in r.title.iter().enumerate() {
        let mut limit = RIGHT - TITLE_X;
        if j == 0 && !r.label.is_empty() {
            limit -= f.width(CLOCK_TEXT, &r.label).max(151.0) + 24.0;
        }
        assert!(
            f.width(TITLE_TEXT, line) <= limit + 0.001,
            "title {line:?} overflows"
        );
    }
    for line in &r.detail {
        assert!(
            f.width(DETAIL_TEXT, line) <= RIGHT - TITLE_X,
            "detail {line:?} overflows"
        );
    }
}

fn check_group(f: &Fonts<'_>, g: &Group, top: f64) {
    assert!(
        g.y >= top - 0.001 && g.y + g.h <= BOTTOM + 0.001,
        "group {} outside the page",
        g.date
    );
    let mut y = g.y;
    for r in &g.rows {
        assert!(
            r.y >= y - 0.001 && r.y + r.h <= g.y + g.h + 0.001,
            "row outside group {}",
            g.date
        );
        check_widths(f, r);
        y = r.y + r.h;
    }
}

fn pages(card: &Card) -> Vec<Page> {
    let set = FontSet::load().expect("fonts");
    let f = Fonts::new(&set, Fallback::ScheduleCard);
    let v = prepare_week(card, &|c| f.covers(c), Template::Orbit).expect("prepare");
    let pages = layout(&pieces(&f, &v.days));
    for p in &pages {
        let mut top = TOP;
        for g in &p.groups {
            check_group(&f, g, top);
            top = g.y + g.h;
        }
    }
    pages
}

#[test]
fn pagination_matches_the_reference_album_sizes() {
    assert_eq!(pages(&cases::card(&cases::find("orbit-busy"))).len(), 2);
    assert_eq!(pages(&cases::card(&cases::find("orbit-overflow"))).len(), 7);
}

#[test]
fn poster_order_and_post_replacements_are_kept() {
    let d = 9;
    let card = week(vec![
        planned(d, "21:00", "방송"),
        Item {
            title: "취소한 방송".to_owned(),
            start: "20:00".to_owned(),
            ..Item::new(super::week::day(d), Status::Cancelled)
        },
        Item {
            title: "휴방".to_owned(),
            ..Item::new(super::week::day(d), Status::Off)
        },
        Item::new(super::week::day(d + 1), Status::Off),
        Item {
            from_post: true,
            ..planned(d + 1, "", "추가 방송")
        },
    ]);
    let pages = pages(&card);
    let (first, second) = (&pages[0].groups[0], &pages[0].groups[1]);
    let kinds: Vec<String> = first
        .rows
        .iter()
        .map(|r| format!("{:?}|{:?}|{}", r.status, r.kind, r.label))
        .collect();
    assert_eq!(first.total, 3);
    assert_eq!(
        kinds,
        [
            format!("{:?}|{:?}|", Status::Off, TimeKind::None),
            format!("{:?}|{:?}|20:00", Status::Cancelled, TimeKind::Cancelled),
            format!("{:?}|{:?}|21:00", Status::Planned, TimeKind::Plain),
        ]
    );
    let added: Vec<String> = second
        .rows
        .iter()
        .map(|r| format!("{}|{}", r.title.join("/"), r.label))
        .collect();
    assert_eq!(second.total, 1);
    assert_eq!(added, ["추가 방송|미정"]);
}

#[test]
fn wrap_breaks_after_clauses_and_between_words() {
    let set = FontSet::load().expect("fonts");
    let f = Fonts::new(&set, Fallback::ScheduleCard);
    for (left, right) in [
        ("H3 로켓 10호기 ·", "MMX 발사 같이 보기"),
        ("Summer", "Festival"),
    ] {
        let text = format!("{left} {right}");
        let limits = (
            f.width(TITLE_TEXT, left) + 1.0,
            f.width(TITLE_TEXT, right) + 1.0,
        );
        assert_eq!(wrap(&f, TITLE_TEXT, &text, limits), [left, right]);
    }
}

#[test]
fn wrap_terminates_on_narrow_or_non_positive_limits() {
    let set = FontSet::load().expect("fonts");
    let f = Fonts::new(&set, Fallback::ScheduleCard);
    for limits in [(0.0, 0.0), (-10.0, -5.0), (1.0, 1.0)] {
        assert_eq!(
            wrap(&f, TITLE_TEXT, "가나다", limits),
            ["가", "나", "다"],
            "{limits:?}"
        );
    }
    assert_eq!(
        wrap(&f, TITLE_TEXT, "  가 나", (0.0, 1.0)),
        ["", "가", "나"]
    );
}

#[test]
fn published_days_only_and_complete_details() {
    let mut card = week(Vec::new());
    card.week_end = card.week_start;
    let place = format!("{}완", "터".repeat(170));
    let note = format!("{}끝", "말".repeat(280));
    card.items = vec![Item {
        place: place.clone(),
        note: note.clone(),
        ..planned(9, "", "일정")
    }];
    let mut detail = String::new();
    for g in pages(&card).iter().flat_map(|p| &p.groups) {
        assert_eq!(g.date, card.week_start);
        for line in g.rows.iter().flat_map(|r| &r.detail) {
            detail.push_str(line);
        }
    }
    assert!(detail.contains(&place) && detail.contains(&note));
}

#[test]
fn featured_day_with_three_broadcasts_stays_on_one_page() {
    let mut card = week(Vec::new());
    let titles = [
        "이과 여자 공감 콜라보",
        "홀로도리 방송",
        "콜라보 방송",
        "술 마시며 이야기 나누기",
    ];
    for (i, title) in (0..).zip(titles) {
        card.items.push(planned(9 + i, "20:00", title));
    }
    let friday = card.week_start + Duration::days(4);
    for (start, title) in [
        ("09:00", "H3 로켓 10호기 · MMX 발사 같이 보기"),
        ("16:00", "PICO PARK 4인 협동"),
        ("22:00", "홀로1 GP · 이 레이스엔 필승법이 있다!"),
    ] {
        card.items.push(Item {
            start: start.to_owned(),
            title: title.to_owned(),
            ..Item::new(friday, Status::Planned)
        });
    }
    let pages = pages(&card);
    assert_eq!(pages.len(), 1);
    let fri = pages[0]
        .groups
        .iter()
        .find(|g| g.date == friday)
        .expect("friday");
    assert_eq!((fri.start, fri.rows.len(), fri.total), (0, 3, 3));
}

fn with_people(with: Vec<String>, tags: Vec<String>) -> Card {
    week(vec![Item {
        with,
        tags,
        ..planned(10, "20:00", "콜라보")
    }])
}

#[test]
fn orbit_rejects_items_beyond_its_people_and_tag_budget() {
    let names = |n: usize, len: usize| {
        (0..n)
            .map(|i| format!("{i}{}", "가".repeat(len - 1)))
            .collect::<Vec<_>>()
    };
    let over = [
        with_people(names(7, 2), Vec::new()),
        with_people(names(1, 31), Vec::new()),
        with_people(Vec::new(), names(4, 2)),
        with_people(Vec::new(), names(1, 21)),
    ];
    for card in &over {
        assert!(matches!(
            prepare_week(card, &|_| true, Template::Orbit),
            Err(RenderError::Budget)
        ));
        assert!(prepare_week(card, &|_| true, Template::Classic).is_ok());
    }
    let edge = with_people(names(6, 30), names(3, 20));
    assert!(prepare_week(&edge, &|_| true, Template::Orbit).is_ok());
}
