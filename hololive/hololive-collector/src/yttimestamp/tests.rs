use serde::Deserialize;

use super::parse_published_at;

const LOOSER_IN_GO: [&str; 10] = [
    "2026-04-10T10:11:12+24:00",
    "2026-04-10T10:11:12-07:60",
    "2026-04-10T10:11:12,5Z",
    "2026-04-10T10:11:12,123Z",
    "2026-04-10T1:11:12Z",
    "2026-04-10T1:11:12+09:00",
    "0000-01-01T00:00:00+01:00",
    "9999-12-31T23:59:59-01:00",
    "2026-04-10T&#4294967345;0:11:12Z",
    "2026-04-10T&#x100000031;0:11:12Z",
];

#[derive(Deserialize)]
struct Row {
    input: String,
    output: Option<String>,
}

#[test]
fn published_times_match_go_except_its_loose_layouts() {
    let rows = include_str!("testdata/go.jsonl")
        .lines()
        .map(|line| serde_json::from_str::<Row>(line).expect("golden row"));
    for row in rows {
        let parsed = parse_published_at(&row.input).map(|at| at.to_string());
        if LOOSER_IN_GO.contains(&row.input.as_str()) {
            assert!(row.output.is_some(), "{}", row.input);
            assert_eq!(parsed, None, "{}", row.input);
        } else {
            assert_eq!(parsed, row.output, "{}", row.input);
        }
    }
}

#[test]
fn published_times_are_utc() {
    let parsed = parse_published_at("&quot;2026-04-10T10:11:12+09:00&quot;").expect("quoted time");
    assert!(parsed.get().offset().is_utc());
    assert_eq!(parsed.to_string(), "2026-04-10T01:11:12Z");
}
