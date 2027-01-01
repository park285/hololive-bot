use hololive_api_shared::scheduleposter::{Row, RowStatus};
use serde::Deserialize;

use super::super::check::{extract_warnings, validate_extracted};
use super::super::extracted::ExtractedRow;
use super::super::text::loose;
use super::super::zone::to_jst_rows;
use super::{NoSharedRow, badge_form, text_key, vote_extracted};
use crate::tests::harness::rows_fixture;

type Runs = Vec<Vec<ExtractedRow>>;

const NO_WARNINGS: [&str; 0] = [];
const NO_ROWS: [ExtractedRow; 0] = [];

fn row(
    date: &str,
    start: Option<&str>,
    tz: Option<&str>,
    status: &str,
    text: &str,
) -> ExtractedRow {
    ExtractedRow {
        date: date.to_owned(),
        start: start.map(str::to_owned),
        tz: tz.map(str::to_owned),
        status: status.to_owned(),
        text: text.to_owned(),
        ..ExtractedRow::default()
    }
}

fn planned() -> ExtractedRow {
    row("2026-11-10", Some("21:00"), Some("JST"), "planned", "雑談")
}

fn song() -> ExtractedRow {
    row("2026-11-12", Some("22:00"), Some("JST"), "planned", "歌枠")
}

fn off() -> ExtractedRow {
    row("2026-11-10", None, Some("JST"), "off", "お休み")
}

fn with_status(mut row: ExtractedRow, status: &str) -> ExtractedRow {
    status.clone_into(&mut row.status);
    row
}

fn with_start(mut row: ExtractedRow, start: Option<&str>) -> ExtractedRow {
    row.start = start.map(str::to_owned);
    row
}

fn with_tz(mut row: ExtractedRow, tz: Option<&str>) -> ExtractedRow {
    row.tz = tz.map(str::to_owned);
    row
}

fn voted(runs: &[Vec<ExtractedRow>]) -> Vec<ExtractedRow> {
    vote_extracted(runs).expect("runs share a row")
}

fn warnings(row: &ExtractedRow) -> Vec<String> {
    extract_warnings(row, "2026-11-09", "2026-11-15")
}

fn stored(runs: &[Vec<ExtractedRow>]) -> Vec<Row> {
    let rows = validate_extracted(&voted(runs)).expect("voted rows are valid");
    to_jst_rows(&rows).expect("rows convert").rows
}

#[test]
fn a_split_on_airing_holds_the_row_as_tentative() {
    let rows = voted(&[
        vec![planned()],
        vec![planned()],
        vec![with_status(planned(), "off")],
    ]);
    assert_eq!(rows[0].status, "tentative");
    assert_eq!(
        warnings(&rows[0]),
        ["E6 실행 간 방송 유무 불일치: off/planned/planned"]
    );
    let rows = voted(&[vec![planned()], vec![with_status(planned(), "cancelled")]]);
    assert_eq!(rows[0].status, "tentative");
    assert_eq!(
        warnings(&rows[0]),
        ["E6 실행 간 방송 유무 불일치: cancelled/planned"]
    );
}

#[test]
fn rows_only_one_run_saw_are_dropped_and_two_runs_keep_them() {
    let rows = voted(&[vec![planned(), song()], vec![planned()], vec![planned()]]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, "雑談");
    assert_eq!(
        warnings(&rows[0]),
        ["E9 일부 실행에만 있어 뺀 행: 2026-11-12 22:00 歌枠"]
    );
    let rows = voted(&[
        vec![planned(), song()],
        vec![planned()],
        vec![planned(), song()],
    ]);
    assert_eq!(rows.len(), 2);
    assert_eq!(warnings(&rows[0]), NO_WARNINGS);
    assert_eq!(rows[1].text, "歌枠");
    assert_eq!(warnings(&rows[1]), ["E8 일부 실행에만 있는 행: 2/3"]);
}

#[test]
fn splits_within_one_side_settle_without_warnings() {
    let tentative = with_status(planned(), "tentative");
    let cancelled = with_status(off(), "cancelled");
    let cases: [(Runs, &str); 4] = [
        (
            vec![vec![planned()], vec![tentative.clone()], vec![planned()]],
            "planned",
        ),
        (vec![vec![planned()], vec![tentative]], "tentative"),
        (vec![vec![off()], vec![cancelled.clone()]], "off"),
        (
            vec![vec![off()], vec![cancelled.clone()], vec![cancelled]],
            "cancelled",
        ),
    ];
    for (runs, want) in cases {
        let rows = voted(&runs);
        assert_eq!(rows[0].status, want);
        assert!(
            warnings(&rows[0])
                .iter()
                .all(|warning| !warning.contains("E6")),
            "{want}"
        );
    }
}

#[test]
fn values_no_two_runs_agree_on_are_warned() {
    let late = with_start(planned(), Some("22:00"));
    let later = with_start(planned(), Some("23:00"));
    let rows = voted(&[vec![planned()], vec![late.clone()], vec![later]]);
    assert_eq!(
        warnings(&rows[0]),
        ["E7 실행 간 값 불일치: 시작 21:00/22:00/23:00"]
    );
    let rows = voted(&[vec![planned()], vec![late], vec![planned()]]);
    assert_eq!(rows[0].start.as_deref(), Some("21:00"));
    assert_eq!(warnings(&rows[0]), NO_WARNINGS);
    let mut members = planned();
    members.badges = vec!["メン限".to_owned()];
    let mut spoken = planned();
    "雑談 メン限".clone_into(&mut spoken.text);
    let rows = voted(&[vec![planned()], vec![members.clone()]]);
    assert!(
        warnings(&rows[0])
            .contains(&"E7 실행 간 값 불일치: 원문·배지 雑談/雑談 [メン限]".to_owned())
    );
    let rows = voted(&[vec![planned()], vec![members], vec![spoken]]);
    assert!(
        warnings(&rows[0])
            .contains(&"E7 실행 간 값 불일치: 원문·배지 雑談/雑談 [メン限]/雑談 メン限".to_owned())
    );
}

#[test]
fn times_and_zones_compare_as_the_card_reads_them() {
    let early = with_start(planned(), Some("9:00"));
    let padded = with_start(planned(), Some("09:00"));
    let lower = with_tz(early.clone(), Some("jst"));
    let bare = with_tz(early.clone(), None);
    let pacific = with_tz(planned(), Some("PT"));
    let daylight = with_tz(planned(), Some("PDT"));
    let standard = with_tz(planned(), Some("pst"));
    let cases: [Runs; 3] = [
        vec![vec![early.clone()], vec![padded]],
        vec![vec![early], vec![lower], vec![bare]],
        vec![vec![pacific], vec![daylight], vec![standard]],
    ];
    for runs in cases {
        assert_eq!(warnings(&voted(&runs)[0]), NO_WARNINGS);
    }
}

#[test]
fn a_split_on_the_zone_holds_timed_rows_only() {
    let pacific = with_tz(planned(), Some("PT"));
    let rows = voted(&[
        vec![pacific.clone()],
        vec![pacific.clone()],
        vec![planned()],
    ]);
    assert_eq!(rows[0].status, "tentative");
    assert_eq!(warnings(&rows[0]), ["E10 실행 간 시간대 불일치: JST/PT/PT"]);
    assert_eq!(
        stored(&[
            vec![pacific.clone()],
            vec![pacific.clone()],
            vec![planned()]
        ])[0]
            .source_zone,
        "PT"
    );
    let rows = voted(&[vec![pacific.clone()], vec![pacific.clone()], vec![pacific]]);
    assert_eq!(rows[0].status, "planned");
    assert_eq!(warnings(&rows[0]), NO_WARNINGS);
    let untimed = with_start(planned(), None);
    let untimed_pacific = with_tz(untimed.clone(), Some("PT"));
    let rows = voted(&[
        vec![untimed_pacific.clone()],
        vec![untimed_pacific],
        vec![untimed],
    ]);
    assert_eq!(rows[0].status, "planned");
    assert!(
        warnings(&rows[0])
            .iter()
            .all(|warning| !warning.starts_with("E10"))
    );
}

#[test]
fn the_most_common_zone_label_of_agreeing_runs_is_kept() {
    let korean = with_tz(planned(), Some("KST"));
    let offset = with_tz(planned(), Some("UTC+9"));
    let bare = with_tz(planned(), None);
    let cases: [(Runs, &str); 6] = [
        (
            vec![vec![korean.clone()], vec![bare.clone()], vec![planned()]],
            "",
        ),
        (
            vec![vec![offset.clone()], vec![bare.clone()], vec![bare.clone()]],
            "",
        ),
        (
            vec![
                vec![korean.clone()],
                vec![offset.clone()],
                vec![bare.clone()],
            ],
            "",
        ),
        (
            vec![vec![bare], vec![korean.clone()], vec![korean.clone()]],
            "KST",
        ),
        (
            vec![vec![offset.clone()], vec![offset], vec![planned()]],
            "UTC+9",
        ),
        (
            vec![vec![korean.clone()], vec![korean.clone()], vec![korean]],
            "KST",
        ),
    ];
    for (runs, want) in cases {
        let rows = stored(&runs);
        assert_eq!(rows[0].source_zone, want);
        assert_eq!(rows[0].day.to_string(), "2026-11-10");
        assert_eq!(rows[0].status, RowStatus::Planned);
    }
}

#[test]
fn most_runs_seeing_no_row_vote_for_no_rows() {
    assert_eq!(voted(&[vec![], vec![], vec![planned()]]), NO_ROWS);
    assert_eq!(voted(&[vec![planned()], vec![], vec![]]), NO_ROWS);
}

#[test]
fn equally_long_matches_keep_the_earliest_continuation() {
    let first = row("2026-11-10", Some("21:00"), Some("JST"), "planned", "ab");
    let other = row("2026-11-10", Some("22:00"), Some("JST"), "planned", "acba");
    let rows = voted(&[vec![first], vec![other]]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, "ab");
}

#[test]
fn runs_sharing_no_row_fail() {
    let other = row("2026-11-14", None, None, "planned", "マイクラ");
    assert_eq!(
        vote_extracted(&[vec![planned()], vec![song()], vec![other]]),
        Err(NoSharedRow)
    );
}

#[derive(Deserialize)]
struct HarnessPoster {
    name: String,
    rows: Vec<ExtractedRow>,
}

#[test]
fn agreeing_runs_return_unchanged() {
    let posters: Vec<HarnessPoster> = rows_fixture("posters.json");
    for poster in posters {
        let three = [
            poster.rows.clone(),
            poster.rows.clone(),
            poster.rows.clone(),
        ];
        assert_eq!(voted(&three), poster.rows, "{}", poster.name);
        let two = [poster.rows.clone(), poster.rows.clone()];
        assert_eq!(voted(&two), poster.rows, "{}", poster.name);
    }
}

type FoldCase = (&'static str, &'static str, &'static str, &'static str);

const FOLDS: [FoldCase; 10] = [
    (
        "  \u{ff03}Members Only ",
        "membersonly",
        "members only",
        "membersonly",
    ),
    ("Stra\u{df}e#", "strasse", "strasse", "stra\u{df}e"),
    ("\u{130}stanbul", "istanbul", "i\u{307}stanbul", "istanbul"),
    (
        "\u{1c5}emal",
        "d\u{17e}emal",
        "d\u{17e}emal",
        "d\u{17e}emal",
    ),
    (
        "\u{3a3}\u{39f}\u{3a6}\u{399}\u{391} \u{3c2}",
        "\u{3c3}\u{3bf}\u{3c6}\u{3b9}\u{3b1}\u{3c3}",
        "\u{3c3}\u{3bf}\u{3c6}\u{3b9}\u{3b1} \u{3c3}",
        "\u{3c3}\u{3bf}\u{3c6}\u{3b9}\u{3b1}\u{3c2}",
    ),
    (
        "\u{1e9e}tra\u{df}e",
        "sstrasse",
        "sstrasse",
        "\u{df}tra\u{df}e",
    ),
    (
        "\u{216b} \u{337f} \u{fb01}",
        "xii\u{682a}\u{5f0f}\u{4f1a}\u{793e}fi",
        "xii \u{682a}\u{5f0f}\u{4f1a}\u{793e} fi",
        "xii\u{682a}\u{5f0f}\u{4f1a}\u{793e}fi",
    ),
    (
        "\u{30e1}\u{30f3}\u{9650}",
        "\u{30e1}\u{30f3}\u{9650}",
        "\u{30e1}\u{30f3}\u{9650}",
        "\u{30e1}\u{30f3}\u{9650}",
    ),
    (
        "\u{ff21}\u{ff22}\u{ff23}\u{ff11}\u{ff12}\u{ff13}",
        "abc123",
        "abc123",
        "abc123",
    ),
    (
        "\u{ff71}\u{ff72}\u{ff73}\u{ff74}\u{ff75} \u{ff8a}\u{ff9f}",
        "\u{30a2}\u{30a4}\u{30a6}\u{30a8}\u{30aa}\u{30d1}",
        "\u{30a2}\u{30a4}\u{30a6}\u{30a8}\u{30aa} \u{30d1}",
        "\u{30a2}\u{30a4}\u{30a6}\u{30a8}\u{30aa}\u{30d1}",
    ),
];

#[test]
fn folding_matches_go_cases_fold_and_nfkc() {
    for (text, key, badge, loose_form) in FOLDS {
        assert_eq!(
            text_key(text).into_iter().collect::<String>(),
            key,
            "{text:?}"
        );
        assert_eq!(badge_form(text), badge, "{text:?}");
        assert_eq!(loose(text), loose_form, "{text:?}");
    }
}
