use hololive_api_shared::scheduleposter::{Row, RowStatus, Week};
use std::assert_matches;

use super::{lookup_zone, rows_day_shift, to_jst_rows};
use crate::dates::parse_date;

struct Case {
    input: &'static [&'static str],
    rows: &'static [&'static str],
    poster_shift: i64,
    day_shift: i64,
}

const CASES: &[Case] = &[
    Case {
        input: &[
            "2026-03-07,19:00,21:00,PDT",
            "2026-03-08,01:30,03:30,PDT",
            "2026-03-08,02:30,,PT",
            "2026-03-09,,,",
        ],
        rows: &[
            "2026-03-08|12:00|14:00|JST|PDT",
            "2026-03-08|18:30|19:30|JST|PDT",
            "2026-03-08|18:30||JST|PT",
            "2026-03-09|||JST|PDT",
        ],
        poster_shift: 0,
        day_shift: 0,
    },
    Case {
        input: &[
            "2026-11-01,01:30,02:30,PST",
            "2026-10-31,23:00,26:00,PT",
            "2026-11-02,,,",
        ],
        rows: &[
            "2026-11-01|17:30|19:30|JST|PST",
            "2026-11-01|15:00|19:00|JST|PT",
            "2026-11-03|||JST|PST",
        ],
        poster_shift: 0,
        day_shift: 0,
    },
    Case {
        input: &[
            "2026-03-29,02:30,04:00,CET",
            "2026-10-25,02:30,03:30,CEST",
            "2026-03-28,20:00,,CET",
        ],
        rows: &[
            "2026-03-29|10:30|11:00|JST|CET",
            "2026-10-25|10:30|11:30|JST|CEST",
            "2026-03-28|28:00||JST|CET",
        ],
        poster_shift: 0,
        day_shift: 0,
    },
    Case {
        input: &[
            "2026-04-05,02:30,03:15,AEDT",
            "2026-10-04,02:30,,AEST",
            "2026-10-03,23:30,,AET",
        ],
        rows: &[
            "2026-04-04|25:30|26:15|JST|AEDT",
            "2026-10-03|25:30||JST|AEST",
            "2026-10-03|22:30||JST|AET",
        ],
        poster_shift: -1,
        day_shift: -1,
    },
    Case {
        input: &["2026-03-29,00:30,01:30,BST", "2026-10-25,01:30,,BST"],
        rows: &[
            "2026-03-29|09:30|10:30|JST|BST",
            "2026-10-25|10:30||JST|BST",
        ],
        poster_shift: 0,
        day_shift: 0,
    },
    Case {
        input: &[
            "2026-05-01,20:00,22:00,UTC+5:30",
            "2026-05-02,08:00,,GMT-3",
            "2026-05-03,,,",
        ],
        rows: &[
            "2026-05-01|23:30|25:30|JST|UTC+5:30",
            "2026-05-02|20:00||JST|GMT-3",
            "2026-05-03|||JST|UTC+5:30",
        ],
        poster_shift: 0,
        day_shift: 0,
    },
    Case {
        input: &[
            "2026-05-01,21:00,,KST",
            "2026-05-02,,,",
            "2026-05-03,25:30,27:00,JST",
        ],
        rows: &[
            "2026-05-01|21:00||JST|KST",
            "2026-05-02||||",
            "2026-05-03|25:30|27:00|JST|",
        ],
        poster_shift: 0,
        day_shift: 0,
    },
    Case {
        input: &[
            "2026-05-01,10:00,,ET",
            "2026-05-02,22:00,,ET",
            "2026-05-03,,,ET",
        ],
        rows: &[
            "2026-05-01|23:00||JST|ET",
            "2026-05-03|11:00||JST|ET",
            "2026-05-04|||JST|ET",
        ],
        poster_shift: 0,
        day_shift: 1,
    },
    Case {
        input: &[
            "2026-05-01,07:00,,UTC",
            "2026-05-02,16:00,,UTC",
            "2026-05-03,,,",
        ],
        rows: &[
            "2026-05-01|16:00||JST|UTC",
            "2026-05-02|25:00||JST|UTC",
            "2026-05-03|||JST|UTC",
        ],
        poster_shift: 0,
        day_shift: 0,
    },
    Case {
        input: &[
            "2026-05-01,20:00,,WIB",
            "2026-05-02,23:00,29:59,WIB",
            "2026-05-04,,,WIB",
        ],
        rows: &[
            "2026-05-01|22:00||JST|WIB",
            "2026-05-02|25:00||JST|WIB",
            "2026-05-04|||JST|WIB",
        ],
        poster_shift: 0,
        day_shift: 1,
    },
];

fn parse_day(text: &str) -> time::Date {
    parse_date(text).expect("day")
}

fn row(spec: &str) -> Row {
    let fields: Vec<&str> = spec.split(',').collect();
    let mut row = Row::new(parse_day(fields[0]), RowStatus::Planned, "x");
    fields[1].clone_into(&mut row.start);
    fields[2].clone_into(&mut row.end);
    fields[3].clone_into(&mut row.tz);
    row
}

fn shown(row: &Row) -> String {
    format!(
        "{}|{}|{}|{}|{}",
        row.day, row.start, row.end, row.tz, row.source_zone
    )
}

#[test]
fn conversions_match_go_across_dst_gaps_folds_and_fixed_offsets() {
    let week = Week::new(parse_day("2026-04-27"), parse_day("2026-05-03")).expect("week");
    for case in CASES {
        let rows: Vec<Row> = case.input.iter().map(|spec| row(spec)).collect();
        let converted = to_jst_rows(&rows).expect("convert");
        let got: Vec<String> = converted.rows.iter().map(shown).collect();
        assert_eq!(got, case.rows, "{:?}", case.input);
        assert_eq!(
            converted.poster_shift, case.poster_shift,
            "{:?}",
            case.input
        );
        assert_eq!(
            rows_day_shift(&converted.rows, week, converted.poster_shift),
            case.day_shift,
            "{:?}",
            case.input
        );
    }
}

#[test]
fn offsets_beyond_fourteen_hours_are_unsupported() {
    let error = to_jst_rows(&[row("2026-05-01,20:00,,UTC+14:30")]).expect_err("unsupported");
    assert_matches!(error, super::ZoneError::Unsupported { .. });
    assert_eq!(
        hololive_shared::failure::render(&error),
        "convert row 1 zone \"UTC+14:30\": extracted row has a time zone that cannot be converted to JST"
    );
}

#[test]
fn zone_keys_follow_go_labels() {
    let key = |tz: &str| lookup_zone(tz).map(|zone| (zone.key, zone.converted));
    assert_eq!(key(" jst "), Ok(("JST".to_owned(), false)));
    assert_eq!(key("KST"), Ok(("JST".to_owned(), true)));
    assert_eq!(key("UTC+9"), Ok(("JST".to_owned(), true)));
    assert_eq!(key("GMT-3"), Ok(("UTC-03:00".to_owned(), true)));
    assert_eq!(key("pdt"), Ok(("PT".to_owned(), true)));
    assert_eq!(key("CEST"), Ok(("CET".to_owned(), true)));
    assert!(key("IST").is_err());
}
