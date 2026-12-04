use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{CatalogObservation, CutoffObservation, Rank, Score};

const NULLS_GO_TREATS_AS_ZERO: [&str; 3] = [
    r#"{"chapters":null}"#,
    r#"{"chapters":[{"starts_at":null}]}"#,
    r#"{"ranks":null}"#,
];

#[derive(Deserialize)]
struct Row {
    kind: String,
    input: String,
    output: Option<String>,
}

fn round_trip<T: DeserializeOwned + Serialize>(input: &str) -> Option<String> {
    let value = crate::strictjson::decode::<T>(input.as_bytes()).ok()?;
    Some(serde_json::to_string(&value).expect("encode observation"))
}

#[test]
fn observations_round_trip_like_go_json_v2() {
    let rows = include_str!("testdata/go.jsonl")
        .lines()
        .map(|line| serde_json::from_str::<Row>(line).expect("golden row"));
    for row in rows {
        let encoded = match row.kind.as_str() {
            "catalog" => round_trip::<CatalogObservation>(&row.input),
            "cutoff" => round_trip::<CutoffObservation>(&row.input),
            other => panic!("unknown kind {other}"),
        };
        if NULLS_GO_TREATS_AS_ZERO.contains(&row.input.as_str()) {
            assert!(row.output.is_some(), "{}", row.input);
            assert_eq!(encoded, None, "{}", row.input);
        } else {
            assert_eq!(encoded, row.output, "{}", row.input);
        }
    }
}

#[test]
fn scores_are_quoted_integers() {
    let rank = Rank {
        rank: 3,
        score: Some(Score(-42)),
    };
    assert_eq!(
        serde_json::to_string(&rank).expect("encode rank"),
        r#"{"rank":3,"score":"-42"}"#
    );
    let decoded: Rank = serde_json::from_str(r#"{"rank":3,"score":"-0"}"#).expect("negative zero");
    assert_eq!(decoded.score, Some(Score(0)));
}
