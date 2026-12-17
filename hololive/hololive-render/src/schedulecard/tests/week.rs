use time::{Date, Duration, Month, PrimitiveDateTime, Time};

use crate::schedulecard::layout::{TimeKind, time_label};
use crate::schedulecard::prepare::{
    MAX_SLOTS_PER_DAY, NO_TIME, Slot, View, clean_text, prepare, title_states,
};
use crate::schedulecard::{Card, InvalidCard, Item, ItemError, RenderError, Status};

pub fn day(d: u8) -> Date {
    Date::from_calendar_date(2026, Month::November, d).expect("valid test date")
}

pub fn week(items: Vec<Item>) -> Card {
    let at = PrimitiveDateTime::new(day(12), Time::from_hms(10, 30, 0).expect("valid time"));
    Card {
        channel_id: "UC-unknown".to_owned(),
        member_name: "소라시나 소피아".to_owned(),
        week_start: day(9),
        week_end: day(15),
        extracted_at: at.assume_utc(),
        items,
        photo: None,
        variant: None,
        provisional: false,
    }
}

#[test]
fn provisional_card_uses_collected_updated_label() {
    let mut card = week(Vec::new());
    assert_eq!(view(&card).updated, "2026.11.12 19:30 업데이트");
    card.provisional = true;
    assert_eq!(view(&card).updated, "수집 일정 · 2026.11.12 19:30");
}

pub fn planned(d: u8, start: &str, title: &str) -> Item {
    Item {
        start: start.to_owned(),
        title: title.to_owned(),
        ..Item::new(day(d), Status::Planned)
    }
}

fn every(_: char) -> bool {
    true
}

fn view(card: &Card) -> View<'_> {
    prepare(card, &every).expect("prepare")
}

fn titles(slots: &[Slot]) -> Vec<&str> {
    slots.iter().map(|s| s.main.as_str()).collect()
}

fn labels(slots: &[Slot]) -> Vec<(String, String, TimeKind)> {
    slots
        .iter()
        .map(|s| {
            let (label, kind) = time_label(s);
            (s.main.clone(), label, kind)
        })
        .collect()
}

fn row(main: &str, label: &str, kind: TimeKind) -> (String, String, TimeKind) {
    (main.to_owned(), label.to_owned(), kind)
}

#[test]
fn week_keeps_seven_days_orders_slots_and_formats_labels() {
    let card = week(vec![
        planned(8, "20:00", "지난 주"),
        planned(10, "", "시각 미정"),
        planned(10, "25:30", "심야"),
        planned(10, "9:05", "아침"),
        planned(10, "", "두 번째 미정"),
        planned(16, "20:00", "다음 주"),
    ]);
    let v = view(&card);
    let dates: Vec<Date> = v.days.iter().map(|d| d.date).collect();
    let want: Vec<Date> = (0..7).map(|i| day(9) + Duration::days(i)).collect();
    assert_eq!(dates, want);
    for (i, d) in v.days.iter().enumerate().filter(|(i, _)| *i != 1) {
        assert_eq!(
            titles(&d.slots),
            Vec::<&str>::new(),
            "day {i} must drop out-of-week items"
        );
    }
    assert_eq!(
        titles(&v.days[1].slots),
        ["아침", "심야", "시각 미정", "두 번째 미정"]
    );
    assert_eq!(v.days[1].slots[0].start, "09:05");
    assert_eq!(v.period, "11.09 – 11.15");
    assert_eq!(v.updated, "2026.11.12 19:30 업데이트");
}

#[test]
fn short_week_still_draws_seven_days() {
    let mut card = week(vec![
        planned(13, "20:00", "범위 밖"),
        planned(11, "20:00", "범위 안"),
    ]);
    card.week_end = day(12);
    let v = view(&card);
    assert_eq!(v.days.len(), 7);
    assert_eq!(v.days[4].slots.len(), 0);
    assert_eq!(v.days[2].slots.len(), 1);
    assert_eq!(v.period, "11.09 – 11.12");
}

#[test]
fn busy_day_is_capped_with_a_summary_slot() {
    let hours = [
        "22:00", "10:00", "12:00", "14:00", "16:00", "18:00", "20:00",
    ];
    let items: Vec<Item> = hours
        .iter()
        .map(|h| planned(13, h, &format!("방송 {h}")))
        .collect();
    let card = week(items.clone());
    let v = view(&card);
    let slots = &v.days[4].slots;
    assert_eq!(slots.len(), MAX_SLOTS_PER_DAY);
    assert_eq!(
        titles(&slots[..4]),
        ["방송 10:00", "방송 12:00", "방송 14:00", "방송 16:00"]
    );
    assert_eq!((slots[4].more, slots[4].main.as_str()), (3, "외 3건"));
    let card = week(items[..5].to_vec());
    let v = view(&card);
    assert_eq!(v.days[4].slots.len(), 5);
    assert_eq!(v.days[4].slots[4].more, 0);
}

#[test]
fn out_of_week_rows_are_skipped_before_validation() {
    let card = week(vec![
        planned(16, "30:00", "다음 주"),
        planned(10, "20:00", "방송"),
    ]);
    assert_eq!(view(&card).days[1].slots.len(), 1);
}

fn converted(d: Date, start: &str, title: &str, status: Status) -> Item {
    Item {
        start: start.to_owned(),
        title: title.to_owned(),
        converted: true,
        ..Item::new(d, status)
    }
}

#[test]
fn converted_rows_outside_the_window_fold_into_the_edge_days() {
    let before = |n: i64| day(9) - Duration::days(n);
    let card = week(vec![
        planned(9, "9:00", "첫날"),
        converted(before(1), "10:00", "앞 주", Status::Planned),
        converted(before(2), "23:00", "앞앞 미정", Status::Tentative),
        converted(before(2), "", "시각 없는 앞앞", Status::Planned),
        converted(before(3), "10:00", "사흘 앞", Status::Planned),
        converted(day(23), "10:00", "한 주 뒤", Status::Planned),
        converted(day(10), "21:00", "안쪽", Status::Planned),
        planned(15, "22:00", "끝날"),
        converted(day(16), "25:00", "다음 주", Status::Planned),
        converted(day(16), "20:00", "다음 주 취소", Status::Cancelled),
        converted(day(16), "", "다음 주 휴방", Status::Off),
        converted(day(16), "21:00", "다음 주 휴방 시각", Status::Off),
        planned(16, "20:00", "변환 안 한 다음 주"),
    ]);
    let v = view(&card);
    assert_eq!(
        labels(&v.days[0].slots),
        [
            row("앞앞 미정", "토 23:00 ?", TimeKind::Unsure),
            row("앞 주", "일 10:00", TimeKind::Plain),
            row("첫날", "09:00", TimeKind::Plain),
        ]
    );
    assert_eq!(
        labels(&v.days[1].slots),
        [row("안쪽", "21:00", TimeKind::Plain)]
    );
    assert_eq!(
        labels(&v.days[6].slots),
        [
            row("끝날", "22:00", TimeKind::Plain),
            row("다음 주 취소", "월 20:00", TimeKind::Cancelled),
            row("다음 주", "월 25:00", TimeKind::Plain),
        ]
    );
}

type MergeCase = (Vec<Item>, &'static [&'static str]);

#[test]
fn off_slots_merge_with_the_day_streams() {
    let off = Item::new(day(10), Status::Off);
    let posted_off = Item {
        from_post: true,
        ..Item::new(day(10), Status::Off)
    };
    let canceled = Item {
        start: "21:00".to_owned(),
        title: "취소".to_owned(),
        ..Item::new(day(10), Status::Cancelled)
    };
    let stream = planned(10, "20:00", "방송");
    let added = Item {
        from_post: true,
        ..planned(10, "20:00", "게릴라")
    };
    let maybe = Item {
        title: "게릴라 미정".to_owned(),
        from_post: true,
        ..Item::new(day(10), Status::Tentative)
    };
    let cases: [MergeCase; 6] = [
        (vec![off.clone(), off.clone()], &["휴방"]),
        (vec![off.clone(), stream.clone()], &["휴방", "방송"]),
        (vec![off.clone(), added], &["게릴라"]),
        (vec![off.clone(), maybe], &["게릴라 미정"]),
        (vec![posted_off, stream], &["방송"]),
        (vec![off, canceled], &["취소", "휴방"]),
    ];
    for (items, want) in cases {
        let card = week(items);
        assert_eq!(titles(&view(&card).days[1].slots), want);
    }
}

#[test]
fn change_marks_show_the_previous_time_or_day() {
    let moved = |start: &str, prev: &str, from: Option<Date>, title: &str| Item {
        prev_start: prev.to_owned(),
        moved_from: from,
        ..planned(10, start, title)
    };
    let card = week(vec![
        moved("22:00", "9:30", Some(day(13)), "늦춘 방송"),
        moved("20:00", "", Some(day(13)), "옮긴 방송"),
        moved("12:00", "12:00", Some(day(10)), "그대로"),
        moved("", "21:00", None, "미정으로"),
        moved("25:00", "23:00", None, "자정 넘김"),
        Item {
            prev_start: "99:99".to_owned(),
            ..planned(16, "20:00", "다음 주")
        },
    ]);
    assert_eq!(
        labels(&view(&card).days[1].slots),
        [
            row("그대로", "12:00", TimeKind::Plain),
            row("옮긴 방송", "금 → 20:00", TimeKind::Changed),
            row("늦춘 방송", "09:30 → 22:00", TimeKind::Changed),
            row("자정 넘김", "23:00 → 25:00", TimeKind::Changed),
            row("미정으로", "21:00 → 미정", TimeKind::Changed),
        ]
    );
}

fn slot(status: Status, start: &str, from: &str, more: i32) -> Slot {
    Slot {
        start: start.to_owned(),
        from: from.to_owned(),
        more,
        ..Slot::titled("", status)
    }
}

#[test]
fn time_labels_follow_status_and_change() {
    use Status::{Cancelled, Off, Planned, Tentative};
    use TimeKind::{Changed, None, Plain, Unsure};
    let cases = [
        (slot(Planned, "21:00", "", 0), "21:00", Plain),
        (slot(Planned, "", "", 0), "미정", Unsure),
        (slot(Tentative, "21:00", "", 0), "21:00 ?", Unsure),
        (slot(Tentative, "", "", 0), "미정", Unsure),
        (slot(Off, "21:00", "", 0), "", None),
        (
            slot(Cancelled, "21:00", "", 0),
            "21:00",
            TimeKind::Cancelled,
        ),
        (slot(Cancelled, "", "", 0), "", None),
        (slot(Planned, "", "", 2), "", None),
        (slot(Planned, "22:00", "21:30", 0), "21:30 → 22:00", Changed),
        (slot(Planned, "", "21:30", 0), "21:30 → 미정", Changed),
        (
            slot(Tentative, "22:00", "21:30", 0),
            "21:30 → 22:00 ?",
            Changed,
        ),
        (slot(Planned, "20:00", "금", 0), "금 → 20:00", Changed),
        (slot(Tentative, "", "금", 0), "금 → 미정", Changed),
        (
            slot(Cancelled, "22:00", "21:30", 0),
            "22:00",
            TimeKind::Cancelled,
        ),
        (slot(Off, "", "21:30", 0), "", None),
        (slot(Planned, "22:00", "21:30", 2), "", None),
    ];
    for (s, label, kind) in cases {
        assert_eq!(time_label(&s), (label.to_owned(), kind), "{s:?}");
    }
    assert_eq!(Slot::titled("", Planned).minutes, NO_TIME);
}

fn subtitle_of(with: &[&str], place: &str, note: &str) -> String {
    let card = week(vec![Item {
        with: with.iter().map(|s| (*s).to_owned()).collect(),
        place: place.to_owned(),
        note: note.to_owned(),
        ..planned(10, "20:00", "방송")
    }]);
    view(&card).days[1].slots[0].sub.clone()
}

type WithCase = (&'static [&'static str], &'static str);

#[test]
fn subtitle_joins_people_place_and_note_with_korean_particles() {
    let with_cases: [WithCase; 21] = [
        (&[], ""),
        (&["쿄코"], "(쿄코와 함께)"),
        (&["메라 선배님"], "(메라 선배님과 함께)"),
        (
            &["비쥬 선배", "치하야 선배"],
            "(비쥬 선배 · 치하야 선배와 함께)",
        ),
        (&["쿄코", "그 외 참가자"], "(쿄코 등과 함께)"),
        (&["그 외 참가자"], "(그 외 참가자와 함께)"),
        (&["IRyS"], "(IRyS와 함께)"),
        (&["Hakos Baelz", "Gura L"], "(Hakos Baelz · Gura L과 함께)"),
        (&["홀로멤 3"], "(홀로멤 3과 함께)"),
        (&["팀 2"], "(팀 2와 함께)"),
        (&["아소비!"], "(아소비!와 함께)"),
        (&[" ", "\t", "쿄코"], "(쿄코와 함께)"),
        (
            &["A", "B", "C", "D", "E", "F", "G"],
            "(A · B · C · D · E · F 등과 함께)",
        ),
        (&["루이 선배 (진행)"], "(루이 선배 (진행)와 함께)"),
        (&["라덴 (게스트)"], "(라덴 (게스트)과 함께)"),
        (&["메라 (주최자님)"], "(메라 (주최자님)와 함께)"),
        (&["Song"], "(Song과 함께)"),
        (&["Rock"], "(Rock과 함께)"),
        (
            &["Elizabeth Rose Bloodflame"],
            "(Elizabeth Rose Bloodflame과 함께)",
        ),
        (&["Rose"], "(Rose와 함께)"),
        (
            &["\u{1106}\u{1166}\u{1105}\u{1161}\u{11b7}"],
            "(메람과 함께)",
        ),
    ];
    for (with, want) in with_cases {
        assert_eq!(subtitle_of(with, "", ""), want, "{with:?}");
    }
    assert_eq!(subtitle_of(&[], "메라 채널", ""), "(메라 채널에서)");
    assert_eq!(
        subtitle_of(&[], "", "휴방 가능성 높음"),
        "(휴방 가능성 높음)"
    );
    assert_eq!(
        subtitle_of(&["아소비"], "메라 채널", "멤버십"),
        "(아소비와 함께 · 메라 채널에서 · 멤버십)"
    );
}

fn tags_of(tags: &[&str], title: &str) -> Vec<String> {
    let card = week(vec![Item {
        tags: tags.iter().map(|s| (*s).to_owned()).collect(),
        ..planned(10, "20:00", title)
    }]);
    view(&card).days[1].slots[0].tags.clone()
}

#[test]
fn shown_tags_skip_duplicates_blanks_and_words_already_in_the_title() {
    assert_eq!(
        tags_of(
            &[
                "EN",
                "멤버십 한정",
                "실황",
                "실황",
                "",
                "콜라보",
                "3D",
                "ASMR"
            ],
            "멤버십 한정 방송 (실황 아님)"
        ),
        ["EN", "콜라보", "3D"]
    );
    assert_eq!(
        tags_of(&["EN", "JP", "3D"], "ENDING까지 달리는 JP 서버 3D 방송"),
        ["EN"]
    );
    assert_eq!(
        tags_of(&["A A", "A-A", "가가"], "xA A A 1A-A-A 가가가"),
        Vec::<String>::new()
    );
}

#[test]
fn schedule_text_equality_normalizes_without_truncating_or_dropping_glyphs() {
    use crate::schedulecard::same_text;

    assert!(same_text(
        "  \u{1112}\u{1161}\u{11ab}글\t  방송\u{200b}",
        "한글 방송"
    ));
    assert!(!same_text("한글방송", "한글 방송"));
    assert!(!same_text("잡담", "잡담🎤"));
    let prefix = "가".repeat(500);
    assert!(!same_text(&format!("{prefix} 1"), &format!("{prefix} 2")));
}

#[test]
fn clean_text_normalizes_and_clamps() {
    let cases = [
        ("노래\n방송\t\u{7}끝", "노래 방송 끝", 40),
        ("abc\u{202e}def\u{200b}", "abcdef", 40),
        ("  a   b  ", "a b", 40),
        (
            "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}",
            "한글",
            40,
        ),
    ];
    for (input, want, limit) in cases {
        assert_eq!(clean_text(input, limit, &every), want, "{input:?}");
    }
    let long = "가".repeat(50);
    assert_eq!(
        clean_text(&long, 10, &every),
        format!("{}…", "가".repeat(9))
    );
    let huge = "가".repeat(1 << 20);
    assert_eq!(clean_text(&huge, 120, &every).chars().count(), 120);
}

#[test]
fn highlight_survives_merged_and_folded_slots() {
    let marked = |it: Item| Item {
        highlight: true,
        ..it
    };
    let mut items = vec![
        Item {
            title: "휴방".to_owned(),
            ..Item::new(day(10), Status::Off)
        },
        marked(Item {
            title: "휴식".to_owned(),
            ..Item::new(day(10), Status::Off)
        }),
        planned(11, "20:00", "그대로"),
    ];
    for i in 0..=MAX_SLOTS_PER_DAY {
        let item = planned(12, &format!("{:02}:00", 14 + i), &format!("방송 {}", i + 1));
        items.push(if i == MAX_SLOTS_PER_DAY {
            marked(item)
        } else {
            item
        });
    }
    let card = week(items);
    let v = view(&card);
    let marks = |slots: &[Slot]| slots.iter().map(|s| s.highlight).collect::<Vec<_>>();
    assert_eq!(marks(&v.days[1].slots), [true]);
    assert_eq!(marks(&v.days[2].slots), [false]);
    let thursday = &v.days[3].slots;
    let last = &thursday[thursday.len() - 1];
    assert!(last.more > 0 && last.highlight);
    assert!(!marks(&thursday[..thursday.len() - 1]).contains(&true));
}

fn rejected(card: &Card) -> InvalidCard {
    match prepare(card, &every) {
        Err(RenderError::InvalidCard(reason)) => reason,
        other => panic!("want InvalidCard, got {:?}", other.map(|v| v.days.len())),
    }
}

#[test]
fn malformed_start_and_end_times_are_rejected() {
    for start in ["21:60", "30:00", "+1:00", "9:5"] {
        let card = week(vec![planned(9, start, "x")]);
        assert_eq!(
            rejected(&card),
            InvalidCard::Item {
                number: 1,
                source: ItemError::InvalidTime(start.to_owned())
            }
        );
    }
    let bad_end = week(vec![Item {
        end: "late".to_owned(),
        ..planned(9, "", "x")
    }]);
    assert_eq!(
        rejected(&bad_end),
        InvalidCard::Item {
            number: 1,
            source: ItemError::InvalidTime("late".to_owned())
        }
    );
}

#[test]
fn malformed_previous_start_is_rejected_with_its_cause() {
    for prev in ["30:00", "21時"] {
        let card = week(vec![Item {
            prev_start: prev.to_owned(),
            ..planned(9, "20:00", "x")
        }]);
        assert_eq!(
            rejected(&card),
            InvalidCard::Item {
                number: 1,
                source: ItemError::PreviousStart(Box::new(ItemError::InvalidTime(prev.to_owned())))
            }
        );
    }
}

#[test]
fn reversed_long_and_overfull_weeks_are_rejected() {
    let mut reversed = week(Vec::new());
    reversed.week_end = day(8);
    assert_eq!(
        rejected(&reversed),
        InvalidCard::Week {
            start: day(9),
            end: day(8)
        }
    );
    let mut long = week(Vec::new());
    long.week_end = day(16);
    assert_eq!(
        rejected(&long),
        InvalidCard::Week {
            start: day(9),
            end: day(16)
        }
    );
    let many = week(vec![planned(10, "", "x"); 101]);
    assert_eq!(rejected(&many), InvalidCard::TooManyItems(101));
}

#[test]
fn extreme_dates_and_timestamps_do_not_panic() {
    let mut max_week = week(Vec::new());
    max_week.week_start = Date::MAX;
    max_week.week_end = Date::MAX;
    assert_eq!(
        rejected(&max_week),
        InvalidCard::Week {
            start: Date::MAX,
            end: Date::MAX,
        }
    );

    let mut min_week = week(vec![
        converted(Date::MIN, "10:00", "최소일", Status::Planned),
        converted(Date::MAX, "20:00", "최대일", Status::Planned),
    ]);
    min_week.week_start = Date::MIN;
    min_week.week_end = Date::MIN;
    let min_view = view(&min_week);
    assert_eq!(min_view.days.len(), 7);
    assert_eq!(titles(&min_view.days[0].slots), ["최소일"]);

    let late_start = Date::MAX - Duration::days(6);
    let mut late_week = week(vec![
        converted(Date::MIN, "09:00", "아주 과거", Status::Planned),
        converted(
            late_start - Duration::days(1),
            "23:00",
            "직전일",
            Status::Planned,
        ),
        converted(Date::MAX, "20:00", "마지막날", Status::Planned),
    ]);
    late_week.week_start = late_start;
    late_week.week_end = Date::MAX;
    late_week.extracted_at =
        PrimitiveDateTime::new(Date::MAX, Time::from_hms(16, 0, 0).expect("valid time"))
            .assume_utc();
    let late_view = view(&late_week);
    assert_eq!(late_view.days.len(), 7);
    assert_eq!(titles(&late_view.days[0].slots), ["직전일"]);
    assert_eq!(titles(&late_view.days[6].slots), ["마지막날"]);
    assert_eq!(late_view.updated, "9999.12.31 16:00 업데이트");
}

#[test]
fn empty_tag_is_never_matched_by_title_states() {
    assert!(!title_states("방송 제목", ""));
    assert!(!title_states("", ""));
}
