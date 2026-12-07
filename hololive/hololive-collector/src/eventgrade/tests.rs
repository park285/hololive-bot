use std::time::SystemTime;

use hololive_shared::rfc3339::Timestamp;
use hololive_shared::strictjson;
use serde::Deserialize;
use time::OffsetDateTime;

use super::runner::{catalog_body, cutoff_body};
use super::secret::GameConfig;
use super::wire::{
    AckRequest, Bootstrap, BorderQuery, BorderRequest, BorderResponse, CatalogResponse,
    PROTOCOL_VERSION, RegionRequest, Status,
};

const GOLDEN: &str = include_str!("testdata/go.jsonl");
const RUST_REJECTS: [&str; 1] = ["border started missing"];
const FIXTURE_CONFIG: &str = r#"{"app_version":"fixture-app","api_secret":"fixture-api","credentials":{"jp":"fixture-jp","us":"fixture-us","as":"fixture-as"}}"#;

#[derive(Debug, Deserialize)]
struct Row {
    name: String,
    kind: String,
    #[serde(default)]
    op: String,
    #[serde(default)]
    region: String,
    #[serde(default)]
    conflicts: Vec<String>,
    query: Option<Query>,
    #[serde(default)]
    want: String,
    #[serde(default)]
    raw: String,
    accepted: bool,
    body: Option<String>,
    started_at: Option<String>,
    observed_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Query {
    region: String,
    event_id: String,
    chapter_id: String,
    final_after: String,
    binding_observed_at: String,
}

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    accepted: bool,
    body: Option<String>,
    started_at: Option<String>,
    observed_at: Option<String>,
}

impl Query {
    fn border(&self) -> BorderQuery {
        BorderQuery {
            region: self.region.clone(),
            event_id: self.event_id.clone(),
            chapter_id: self.chapter_id.clone(),
            final_after: self.final_after.parse().expect("final_after"),
            binding_observed_at: self
                .binding_observed_at
                .parse()
                .expect("binding_observed_at"),
        }
    }
}

fn utc(at: SystemTime) -> String {
    Timestamp::new(OffsetDateTime::from(at))
        .expect("timestamp")
        .utc()
        .to_string()
}

fn rejected() -> Outcome {
    Outcome {
        accepted: false,
        body: None,
        started_at: None,
        observed_at: None,
    }
}

fn accepted(body: String) -> Outcome {
    Outcome {
        accepted: true,
        body: Some(body),
        started_at: None,
        observed_at: None,
    }
}

fn request(row: &Row) -> Outcome {
    let body = match row.op.as_str() {
        "bootstrap" => {
            let config: GameConfig =
                strictjson::decode(FIXTURE_CONFIG.as_bytes()).expect("fixture");
            serde_json::to_string(&Bootstrap {
                version: PROTOCOL_VERSION,
                secret: &config,
            })
        }
        "catalog" => serde_json::to_string(&RegionRequest {
            version: PROTOCOL_VERSION,
            operation: "catalog",
            region: &row.region,
        }),
        "ack" => serde_json::to_string(&AckRequest {
            version: PROTOCOL_VERSION,
            operation: "ack",
            region: &row.region,
            conflicts: &row.conflicts,
        }),
        _ => {
            let query = row.query.as_ref().expect("query").border();
            serde_json::to_string(&BorderRequest::new(&query))
        }
    };
    accepted(body.expect("encode request"))
}

fn status(row: &Row) -> Outcome {
    match strictjson::decode::<Status>(row.raw.as_bytes()) {
        Ok(status) if status.version == PROTOCOL_VERSION && status.status == row.want => Outcome {
            body: None,
            ..accepted(String::new())
        },
        _ => rejected(),
    }
}

fn catalog(row: &Row) -> Outcome {
    strictjson::decode::<CatalogResponse>(row.raw.as_bytes())
        .ok()
        .and_then(|response| catalog_body(&row.region, response))
        .map_or_else(rejected, |body| {
            accepted(serde_json::to_string(&body).expect("encode catalog"))
        })
}

fn border(row: &Row) -> Outcome {
    let query = row.query.as_ref().expect("query").border();
    strictjson::decode::<BorderResponse>(row.raw.as_bytes())
        .ok()
        .and_then(|response| cutoff_body(&query, response))
        .map_or_else(rejected, |(window, body)| Outcome {
            started_at: Some(utc(window.started)),
            observed_at: Some(utc(window.observed)),
            ..accepted(serde_json::to_string(&body).expect("encode cutoff"))
        })
}

fn replay(row: &Row) -> Outcome {
    match row.kind.as_str() {
        "request" => request(row),
        "status" => status(row),
        "catalog" => catalog(row),
        _ => border(row),
    }
}

#[test]
fn helper_wire_matches_go() {
    let rows: Vec<Row> = GOLDEN
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden row"))
        .collect();
    assert_eq!(rows.len(), 32);
    for row in &rows {
        let rust = replay(row);
        if RUST_REJECTS.contains(&row.name.as_str()) {
            assert!(row.accepted && !rust.accepted, "{}", row.name);
            continue;
        }
        let go = Outcome {
            accepted: row.accepted,
            body: row.body.clone(),
            started_at: row.started_at.clone(),
            observed_at: row.observed_at.clone(),
        };
        assert_eq!(rust, go, "{}", row.name);
    }
}
