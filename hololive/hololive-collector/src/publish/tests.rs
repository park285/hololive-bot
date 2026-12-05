use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{
    CommunityPageCoverageV1, CommunityPayloadV1, CommunityPostV1, Completeness, Continuity,
    Envelope, LeaseProof, MAX_PAYLOAD_BYTES, ObservationKind as Kind, Provider,
};
use hololive_shared::rfc3339::Timestamp;
use serde_json::{Value, json};
use time::macros::datetime;

use super::{Error, MAX_PUBLISH_BATCH_BYTES, Prepared};
use crate::collection::{EnvelopeSpec, RunOutput, envelope};

mod publisher;
mod repository;

const CHANNEL: &str = "UC_publish_a";

pub(super) fn lease() -> LeaseProof {
    LeaseProof {
        job_key: format!("collector:youtubejs:community_collect:{CHANNEL}"),
        owner_instance: "collector-a".to_owned(),
        fence_epoch: 3,
        projection_generation: 7,
        collection_job_kind: "community_collect".to_owned(),
        scheduled_for: Timestamp::new(datetime!(2026-12-04 09:00:00.123_456_789 UTC))
            .expect("scheduled"),
    }
}

pub(super) fn community(lease: &LeaseProof, subject: &str, generation: i64) -> Envelope {
    community_page(lease, subject, generation, &Page::default())
}

#[derive(Default)]
pub struct Page<'a> {
    pub post: Option<&'a str>,
    pub max_results: Option<i64>,
}

pub fn community_page(
    lease: &LeaseProof,
    subject: &str,
    generation: i64,
    page: &Page<'_>,
) -> Envelope {
    let spec = EnvelopeSpec {
        provider: Provider::YouTubeJs,
        kind: Kind::CommunityPage,
        subject,
        generation,
        lease,
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
    };
    let payload = CommunityPayloadV1 {
        channel_id: subject.to_owned(),
        posts: page
            .post
            .map(|post_id| CommunityPostV1 {
                post_id: post_id.to_owned(),
                channel_id: subject.to_owned(),
                ..CommunityPostV1::default()
            })
            .into_iter()
            .collect(),
        coverage: CommunityPageCoverageV1 {
            channel_id: subject.to_owned(),
            max_results: page.max_results.unwrap_or(10),
            page_count: 1,
            cursor_end: String::new(),
            exhausted: true,
        },
    };
    envelope(&spec, &payload).expect("envelope")
}

fn output(observations: Vec<Envelope>, cursors: &[&str]) -> RunOutput {
    RunOutput::with_cursors(
        observations,
        cursors.iter().map(|cursor| (*cursor).to_owned()).collect(),
        Duration::from_micros(12_345_999),
    )
    .expect("output")
}

fn prepare(observations: Vec<Envelope>, cursors: &[&str]) -> Result<Prepared, Error> {
    Prepared::new(&lease(), &output(observations, cursors))
}

fn rejected(result: Result<Prepared, Error>) -> String {
    result.expect_err("batch accepted").to_string()
}

fn fields(row: &Value, names: &[&str]) -> Value {
    names
        .iter()
        .map(|name| {
            (
                (*name).to_owned(),
                row.get(*name)
                    .cloned()
                    .unwrap_or_else(|| Value::from("absent")),
            )
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

#[test]
fn a_batch_encodes_one_row_per_observation_with_its_checkpoint_cursor() {
    let lease = lease();
    let first = community(&lease, CHANNEL, 1);
    let second = community(&lease, "UC_publish_b", 1);
    let prepared =
        prepare(vec![first.clone(), second], &[r#"{"page": "x"}"#, ""]).expect("prepared");
    assert_eq!(
        (
            prepared.len(),
            prepared.provider(),
            prepared.encoded_bytes()
        ),
        (
            2,
            Provider::YouTubeJs,
            prepared.observations_json().get().len()
        )
    );
    assert_eq!(prepared.subjects(), [CHANNEL, "UC_publish_b"]);
    assert_eq!(prepared.kinds(), ["community_page", "community_page"]);
    let rows: Vec<Value> = serde_json::from_str(prepared.observations_json().get()).expect("rows");
    assert_eq!(fields(&rows[0], &ROW_FIELDS), first_row(&first, &lease));
    assert_eq!(rows[1]["cursor"], Value::Null);
    let contracts: Value =
        serde_json::from_str(prepared.contracts_json().get()).expect("contracts");
    assert_eq!(
        contracts[0],
        json!({"provider": "youtubejs", "observation_kind": "community_page", "schema_version": 1, "contract_generation": 1})
    );
}

const ROW_FIELDS: [&str; 11] = [
    "ordinal",
    "identity",
    "cursor",
    "source_event_at",
    "schedule_observed_at",
    "collection_latency_ms",
    "scheduled_for",
    "payload",
    "job_key",
    "fence_epoch",
    "projection_generation",
];

fn first_row(first: &Envelope, lease: &LeaseProof) -> Value {
    let identity = format!(
        "youtubejs\u{1f}community_page\u{1f}{CHANNEL}\u{1f}{}\u{1f}1\u{1f}1",
        first.observation_key
    );
    let payload: Value = serde_json::from_str(&first.payload).expect("payload");
    json!({
        "ordinal": 0, "identity": identity, "cursor": {"page": "x"}, "source_event_at": null,
        "schedule_observed_at": "absent", "collection_latency_ms": 12_345,
        "scheduled_for": "2026-12-04T09:00:00.123456789Z", "payload": payload,
        "job_key": lease.job_key, "fence_epoch": 3, "projection_generation": 7,
    })
}

#[test]
fn batches_without_observations_or_with_foreign_leases_are_rejected() {
    assert!(
        rejected(prepare(Vec::new(), &[])).contains("observation count must be between 1 and 1024")
    );
    let mut foreign = community(&lease(), CHANNEL, 1);
    foreign.lease.fence_epoch = 4;
    assert!(rejected(prepare(vec![foreign], &[""])).contains("observation 0 lease proof mismatch"));
}

#[test]
fn tampered_or_duplicate_observations_are_rejected() {
    let lease = lease();
    let mut tampered = community(&lease, CHANNEL, 1);
    tampered.payload.push(' ');
    let error = prepare(vec![tampered], &[""]).expect_err("tampered accepted");
    assert!(matches!(error, Error::Envelope { index: 0, .. }), "{error}");
    let same = community(&lease, CHANNEL, 1);
    assert!(
        rejected(prepare(vec![same.clone(), same], &["", ""])).contains("duplicate batch identity")
    );
    let next_generation = community(&lease, CHANNEL, 2);
    let error = rejected(prepare(
        vec![community(&lease, CHANNEL, 1), next_generation],
        &["", ""],
    ));
    assert!(error.contains("duplicate checkpoint identity"), "{error}");
}

#[test]
fn cursors_must_be_bounded_json_objects() {
    let lease = lease();
    for cursor in [
        "[]",
        "null",
        "\"x\"",
        r#"{"a": 1, "a": 2}"#,
        r#"{"a": {"b": 1, "b": 2}}"#,
        r#"{"a": 1e400}"#,
        "{",
    ] {
        let error = rejected(prepare(vec![community(&lease, CHANNEL, 1)], &[cursor]));
        assert!(
            error.contains("checkpoint 0 cursor must be an object"),
            "{cursor}: {error}"
        );
    }
    let large = format!(r#"{{"page": "{}"}}"#, "x".repeat(16_384));
    let error = rejected(prepare(vec![community(&lease, CHANNEL, 1)], &[&large]));
    assert!(
        error.contains("checkpoint 0 cursor is too large"),
        "{error}"
    );
}

#[test]
fn payload_and_batch_byte_limits_hold_before_validation() {
    let lease = lease();
    let mut oversized = community(&lease, CHANNEL, 1);
    oversized.payload = "x".repeat(MAX_PAYLOAD_BYTES + 1);
    let error = prepare(vec![oversized], &[""]).expect_err("oversized accepted");
    assert!(
        matches!(error, Error::PayloadTooLarge { index: 0 }),
        "{error}"
    );
    let observations: Vec<Envelope> = (0..9)
        .map(|index| {
            let mut observation = community(&lease, &format!("UC_{index}"), 1);
            observation.payload = "x".repeat(MAX_PAYLOAD_BYTES);
            observation
        })
        .collect();
    const { assert!(MAX_PAYLOAD_BYTES * 9 > MAX_PUBLISH_BATCH_BYTES) };
    let error = rejected(prepare(observations, &[""; 9]));
    assert!(
        error.contains("aggregate payload and cursor bytes exceed 8388608"),
        "{error}"
    );
}
