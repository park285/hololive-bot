use serde::Deserialize;
use time::macros::datetime;

use super::{Timestamp, format};

#[derive(Deserialize)]
struct Row {
    input: String,
    output: Option<String>,
    utc: Option<String>,
}

fn rows() -> Vec<Row> {
    include_str!("testdata/go.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden row"))
        .collect()
}

fn encode(timestamp: Timestamp) -> String {
    serde_json::to_string(&timestamp).expect("encode timestamp")
}

#[test]
fn json_timestamps_match_go_except_years_outside_the_utc_range() {
    for row in rows() {
        let parsed = row.input.parse::<Timestamp>().ok();
        match (row.output, row.utc.as_deref()) {
            (Some(_), Some("!")) | (None, _) => assert_eq!(parsed, None, "{}", row.input),
            (Some(output), utc) => {
                let parsed = parsed.unwrap_or_else(|| panic!("{} was rejected", row.input));
                assert_eq!(encode(parsed), output, "{}", row.input);
                assert_eq!(Some(encode(parsed.utc()).as_str()), utc, "{}", row.input);
            }
        }
    }
}

#[test]
fn default_is_the_zero_instant_in_any_offset() {
    assert_eq!(encode(Timestamp::default()), "\"0001-01-01T00:00:00Z\"");
    assert!(Timestamp::default().is_zero());
    let shifted: Timestamp = "0001-01-01T09:00:00+09:00".parse().expect("zero in seoul");
    assert!(shifted.is_zero());
    assert!(
        !"0001-01-01T00:00:00.000000001Z"
            .parse::<Timestamp>()
            .expect("after zero")
            .is_zero()
    );
}

#[test]
fn json_null_is_the_zero_instant_and_compact_zones_need_their_own_parser() {
    assert_eq!(
        serde_json::from_str::<Timestamp>("null").expect("null timestamp"),
        Timestamp::default()
    );
    assert!(serde_json::from_str::<Timestamp>("0").is_err());
    assert!("2026-04-10T10:11:12+0900".parse::<Timestamp>().is_err());
    let compact =
        Timestamp::parse_compact_zone("2026-04-10T10:11:12.5-0330").expect("compact zone");
    assert_eq!(compact.to_string(), "2026-04-10T10:11:12.5-03:30");
    assert_eq!(Timestamp::parse_compact_zone("2026-04-10T10:11:12Z"), None);
}

#[test]
fn format_writes_go_rfc3339_nano() {
    assert_eq!(
        format(datetime!(2026-04-10 10:11:12.120 +09:00)),
        "2026-04-10T10:11:12.12+09:00"
    );
    assert_eq!(
        format(datetime!(2026-04-10 10:11:12 -00:30)),
        "2026-04-10T10:11:12-00:30"
    );
    assert_eq!(
        format(datetime!(2026-04-10 10:11:12 UTC)),
        "2026-04-10T10:11:12Z"
    );
    assert_eq!(Timestamp::new(datetime!(9999-12-31 23:00 -02:00)), None);
}
