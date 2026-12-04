use serde_json::Value;

use super::super::{Segment, segments, statements};

const GOLDEN: &str = include_str!("../../../testdata/sqlsplit.jsonl");

fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .expect("array")
        .iter()
        .map(|item| item.as_str().expect("string"))
        .collect()
}

fn recorded_segments(value: &Value) -> Vec<Segment<'_>> {
    value
        .as_array()
        .expect("segments")
        .iter()
        .map(|pair| Segment {
            transactional: pair[0].as_bool().expect("transactional"),
            statements: strings(&pair[1]),
        })
        .collect()
}

#[test]
fn golden_corpus_matches_recorded_results() {
    let mut checked = 0;
    for line in GOLDEN.lines() {
        let record: Value = serde_json::from_str(line).expect("golden line");
        let sql = record["sql"].as_str().expect("sql");
        let expected_statements = record["statements"]
            .as_array()
            .map(|_| strings(&record["statements"]));
        assert_eq!(statements(sql).ok(), expected_statements, "{sql:?}");
        match record.get("error") {
            Some(error) => {
                let got = segments(sql).expect_err("recorded error");
                assert_eq!(
                    format!("{got:?}"),
                    error.as_str().expect("error"),
                    "{sql:?}"
                );
            }
            None => assert_eq!(
                segments(sql).expect("segments"),
                recorded_segments(&record["segments"]),
                "{sql:?}"
            ),
        }
        checked += 1;
    }
    assert!(checked > 400, "golden corpus has {checked} records");
}
