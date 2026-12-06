mod lease;
mod run;
pub mod support;
mod targets;

use std::time::Duration;

use hololive_shared::contracts::sourceobservation::LeaseProof;
use serde::Deserialize;

use super::{Config, JobSpec, release_jitter};
use crate::collection::JobKind;

const GOLDEN: &str = include_str!("testdata/go.jsonl");

#[derive(Deserialize)]
struct Row {
    op: String,
    #[serde(default)]
    provider: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    subject: String,
    #[serde(default)]
    interval_ns: u64,
    #[serde(default)]
    key: String,
    #[serde(default)]
    epoch: i64,
    #[serde(default)]
    min_ns: u64,
    #[serde(default)]
    max_ns: u64,
    #[serde(default)]
    config: Vec<u64>,
    accepted: bool,
    #[serde(default)]
    out: String,
    #[serde(default)]
    nanos: u64,
}

pub fn test_config() -> Config {
    Config {
        lease_ttl: Duration::from_secs(90),
        renew_interval: Duration::from_secs(20),
        renew_timeout: Duration::from_secs(5),
        db_timeout: Duration::from_secs(5),
        cleanup_timeout: Duration::from_secs(5),
        min_release_jitter: Duration::from_millis(100),
        max_release_jitter: Duration::from_millis(200),
        acquisition_batch: 10,
        queue_capacity: 4,
    }
}

fn spec(row: &Row) -> (bool, String) {
    let kind = row
        .kind
        .parse::<JobKind>()
        .ok()
        .filter(|kind| kind.provider().as_str() == row.provider);
    let spec =
        kind.map(|kind| JobSpec::new(kind, &row.subject, Duration::from_nanos(row.interval_ns)));
    match spec {
        Some(Ok(spec)) => (true, spec.key().to_owned()),
        _ => (false, String::new()),
    }
}

fn config(values: &[u64]) -> bool {
    let at = |index: usize| Duration::from_nanos(values[index]);
    Config {
        lease_ttl: at(0),
        renew_interval: at(1),
        renew_timeout: at(2),
        db_timeout: at(3),
        cleanup_timeout: at(4),
        min_release_jitter: at(5),
        max_release_jitter: at(6),
        acquisition_batch: usize::try_from(values[7]).expect("batch"),
        queue_capacity: usize::try_from(values[8]).expect("capacity"),
    }
    .validate()
    .is_ok()
}

fn jitter(row: &Row) -> u64 {
    let proof = LeaseProof {
        job_key: row.key.clone(),
        fence_epoch: row.epoch,
        ..LeaseProof::default()
    };
    let delay = release_jitter(
        &proof,
        Duration::from_nanos(row.min_ns),
        Duration::from_nanos(row.max_ns),
    );
    u64::try_from(delay.as_nanos()).expect("nanos")
}

#[test]
fn keys_specs_jitter_and_config_match_the_go_lease_package() {
    let mut rows = 0;
    for line in GOLDEN.lines() {
        let row: Row = serde_json::from_str(line).expect("golden row");
        let context = format!("{} {} {:?} {}", row.op, row.kind, row.subject, row.key);
        match row.op.as_str() {
            "spec" => assert_eq!(spec(&row), (row.accepted, row.out.clone()), "{context}"),
            "jitter" => assert_eq!(jitter(&row), row.nanos, "{context}"),
            "config" => assert_eq!(config(&row.config), row.accepted, "{:?}", row.config),
            other => panic!("unknown op {other}"),
        }
        rows += 1;
    }
    assert_eq!(rows, 167);
}
