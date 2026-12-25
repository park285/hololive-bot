use hololive_api_shared::scheduleposter::Week;
use hololive_shared::failure::render;

use super::super::extracted::{ExtractedRow, TermOut, TranslatedRow, decode_rows};
use super::super::prompt::{name_table_members, poster_owner, short_ko};
use super::super::rows::combine;
use super::{RowChecker, cap_warnings, validate_extracted, validate_translated};
use crate::tests::harness::{date, members};

fn translated(title: &str) -> TranslatedRow {
    TranslatedRow {
        index: 1,
        title_ko: title.to_owned(),
        ..TranslatedRow::default()
    }
}

#[test]
fn members_sharing_the_owner_channel_are_still_checked() {
    let members = members();
    let named = name_table_members(&members);
    let owner = poster_owner("UCt9H_RpQzhxzlyBxFqrdHqA", &members).expect("owner");
    assert_eq!(short_ko(owner), "후와와");
    let src = ExtractedRow {
        status: "planned".to_owned(),
        text: "コラボ".to_owned(),
        ..ExtractedRow::default()
    };
    let out = TranslatedRow {
        with_ko: vec!["모코코".to_owned()],
        ..translated("콜라보")
    };
    assert_eq!(
        RowChecker::new(owner, &named).warnings(&src, &out),
        ["T12 이름표에 없는 표기로 정한 사람: 모코코 ← コラボ"]
    );
}

#[test]
fn row_errors_do_not_copy_long_model_values() {
    let row = ExtractedRow {
        date: "9".repeat(400_000),
        status: "planned".to_owned(),
        text: "雑談".to_owned(),
        ..ExtractedRow::default()
    };
    let error = validate_extracted(&[row]).expect_err("long date");
    assert!(render(&error).len() < 400);
    let error =
        decode_rows::<ExtractedRow>(&format!(r#"{{"rows":[{{"{}":1}}]}}"#, "x".repeat(100_000)))
            .expect_err("unknown key");
    assert!(render(&error).len() < 400);
}

#[test]
fn decode_rows_bounds_untrusted_responses() {
    let item = format!(r#"{{"text":"{}"}},"#, "a".repeat(1000));
    let huge = format!(r#"{{"rows":[{}{{}}]}}"#, item.repeat(600));
    assert!(
        render(&decode_rows::<ExtractedRow>(&huge).expect_err("too large")).contains("exceeds")
    );
    assert!(decode_rows::<ExtractedRow>(r#"{"rows":[{"date":"2026-11-10","note":"x"}]}"#).is_err());
    let many = format!(
        r#"{{"rows":[{}{{}}]}}"#,
        "{},".repeat(hololive_api_shared::scheduleposter::MAX_ROWS)
    );
    assert!(
        render(&decode_rows::<ExtractedRow>(&many).expect_err("too many")).contains("more than")
    );
    for missing in ["{}", "null", r#"{"rows":null}"#] {
        assert!(decode_rows::<ExtractedRow>(missing).is_err(), "{missing}");
    }
    assert_eq!(
        decode_rows::<ExtractedRow>(r#"{"rows":[]}"#).expect("empty"),
        [] as [ExtractedRow; 0]
    );
    let rows = decode_rows::<ExtractedRow>(
        r#"{"rows":[{"date":"2026-11-10","start":null,"tz":"JST","status":"off","text":"休み","badges":[]}]}"#,
    )
    .expect("row");
    assert_eq!(
        rows,
        [ExtractedRow {
            date: "2026-11-10".to_owned(),
            tz: Some("JST".to_owned()),
            status: "off".to_owned(),
            text: "休み".to_owned(),
            ..ExtractedRow::default()
        }]
    );
}

fn term(ko: &str, basis: &str) -> TermOut {
    TermOut {
        source: "雑談".to_owned(),
        ko: ko.to_owned(),
        basis: basis.to_owned(),
    }
}

fn bad_translations() -> [TranslatedRow; 6] {
    [
        TranslatedRow {
            with_ko: vec!["가".repeat(201)],
            ..translated("잡담")
        },
        TranslatedRow {
            tags_ko: vec!["가".repeat(201)],
            ..translated("잡담")
        },
        TranslatedRow {
            terms: vec![term("잡담", "translated"); 41],
            ..translated("잡담")
        },
        TranslatedRow {
            terms: vec![term(&"가".repeat(201), "translated")],
            ..translated("잡담")
        },
        TranslatedRow {
            terms: vec![term("잡담", "guessed")],
            ..translated("잡담")
        },
        TranslatedRow {
            with_ko: vec!["미코".to_owned(); 41],
            ..translated("잡담")
        },
    ]
}

#[test]
fn translations_outside_the_limits_are_rejected() {
    let cases = bad_translations();
    let members = members();
    let named = name_table_members(&members);
    let owner = poster_owner("UCt9H_RpQzhxzlyBxFqrdHqA", &members).expect("owner");
    let checker = RowChecker::new(owner, &named);
    let src = ExtractedRow {
        date: "2026-11-10".to_owned(),
        start: Some("21:00".to_owned()),
        tz: Some("JST".to_owned()),
        status: "planned".to_owned(),
        text: "雑談".to_owned(),
        ..ExtractedRow::default()
    };
    let base = validate_extracted(std::slice::from_ref(&src)).expect("base");
    let week = Week::new(date("2026-11-09"), date("2026-11-15")).expect("week");
    let combine = |out: &TranslatedRow| {
        combine(
            &base,
            std::slice::from_ref(&src),
            std::slice::from_ref(out),
            week,
            &checker,
        )
    };
    for bad in cases {
        assert!(combine(&bad).is_err(), "{bad:?}");
    }
    combine(&translated("잡담")).expect("valid row");
    assert!(validate_translated(2, &[translated("잡담")]).is_err());
}

#[test]
fn warnings_past_the_cap_are_summarised() {
    let warnings: Vec<String> = (0..42).map(|index| format!("W{index}")).collect();
    let capped = cap_warnings(warnings);
    assert_eq!(capped.len(), 40);
    assert_eq!(capped[0], "W0");
    assert_eq!(capped[38], "W38");
    assert_eq!(capped[39], "경고 3개 생략");
    assert_eq!(cap_warnings(vec!["a".to_owned(); 40]).len(), 40);
}
