use serde::Deserialize;
use serde::Serialize;

use super::{CatalogObservation, CutoffObservation, Rank, Score};

#[derive(Deserialize)]
struct Row {
    kind: String,
    input: String,
    output: Option<String>,
}

fn encode<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("encode observation")
}

#[test]
fn observations_round_trip_like_go_json_v2() {
    let rows = include_str!("testdata/go.jsonl")
        .lines()
        .map(|line| serde_json::from_str::<Row>(line).expect("golden row"));
    for row in rows {
        let input = row.input.as_bytes();
        let encoded = match row.kind.as_str() {
            "catalog" => CatalogObservation::decode(input)
                .ok()
                .map(|value| encode(&value)),
            "cutoff" => CutoffObservation::decode(input)
                .ok()
                .map(|value| encode(&value)),
            other => panic!("unknown kind {other}"),
        };
        assert_eq!(encoded, row.output, "{}", row.input);
    }
}

#[test]
fn scores_are_quoted_integers() {
    let rank = Rank {
        rank: 3,
        score: Some(Score(-42)),
    };
    assert_eq!(encode(&rank), r#"{"rank":3,"score":"-42"}"#);
    let decoded: Rank = serde_json::from_str(r#"{"rank":3,"score":"-0"}"#).expect("negative zero");
    assert_eq!(decoded.score, Some(Score(0)));
}
