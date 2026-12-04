use std::collections::BTreeMap;

use serde::Deserialize;
use time::{Duration, UtcOffset};

use super::Envelope;
use crate::contracts::sourceobservation::{
    Completeness, Continuity, LeaseProof, ObservationError, ObservationKind, Provider,
};
use crate::rfc3339::{Timestamp, format};

const CORPUS: &str = include_str!("testdata/envelopes.jsonl");
const GOLDEN: &str = include_str!("testdata/go.jsonl");

const RUST_REJECTS: [&str; 1] = ["photo/url:https://:443/x"];

#[derive(Deserialize)]
struct Case {
    name: String,
    envelope: Input,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    provider: Provider,
    observation_kind: ObservationKind,
    subject_key: String,
    schema_version: i16,
    contract_generation: i64,
    scheduled_for: Timestamp,
    observed_at: Timestamp,
    #[serde(default)]
    source_event_at: Option<Timestamp>,
    completeness: Completeness,
    continuity: Continuity,
    payload: String,
    #[serde(default)]
    schedule_observed_at: BTreeMap<String, Timestamp>,
    collector_instance: String,
    lease: LeaseProof,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Golden {
    name: String,
    #[serde(default)]
    error: String,
    prepared: Option<Prepared>,
    #[serde(default)]
    tampers: BTreeMap<String, Verdicts>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepared {
    observation_key: String,
    scope_sha256: String,
    payload_sha256: String,
    evidence_sha256: String,
    scheduled_for: String,
    observed_at: String,
    source_event_at: Option<String>,
    lease_scheduled_for: String,
    #[serde(default)]
    schedule_observed_at: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Verdicts {
    validate_prepared: String,
    validate: String,
}

impl Input {
    fn envelope(self) -> Envelope {
        Envelope {
            provider: self.provider,
            observation_kind: self.observation_kind,
            subject_key: self.subject_key,
            observation_key: String::new(),
            schema_version: self.schema_version,
            contract_generation: self.contract_generation,
            scheduled_for: self.scheduled_for,
            observed_at: self.observed_at,
            source_event_at: self.source_event_at,
            scope_sha256: String::new(),
            completeness: self.completeness,
            continuity: self.continuity,
            payload: self.payload,
            schedule_observed_at: self.schedule_observed_at,
            payload_sha256: String::new(),
            evidence_sha256: String::new(),
            collector_instance: self.collector_instance,
            lease: self.lease,
        }
    }
}

fn text(at: Timestamp) -> String {
    format(at.get())
}

fn prepared(envelope: &Envelope) -> Prepared {
    Prepared {
        observation_key: envelope.observation_key.clone(),
        scope_sha256: envelope.scope_sha256.clone(),
        payload_sha256: envelope.payload_sha256.clone(),
        evidence_sha256: envelope.evidence_sha256.clone(),
        scheduled_for: text(envelope.scheduled_for),
        observed_at: text(envelope.observed_at),
        source_event_at: envelope.source_event_at.map(text),
        lease_scheduled_for: text(envelope.lease.scheduled_for),
        schedule_observed_at: envelope
            .schedule_observed_at
            .iter()
            .map(|(video_id, at)| (video_id.clone(), text(*at)))
            .collect(),
    }
}

fn shifted(at: Timestamp, offset: UtcOffset, by: Duration) -> Timestamp {
    Timestamp::new((at.get() + by).to_offset(offset)).expect("shifted time stays in range")
}

fn tamper(name: &str, envelope: &mut Envelope) {
    let zeros = "0".repeat(64);
    let seoul = UtcOffset::from_hms(9, 0, 0).expect("valid offset");
    match name {
        "self" => {}
        "payload-sha256" => envelope.payload_sha256 = zeros,
        "scope-sha256" => envelope.scope_sha256 = zeros,
        "evidence-sha256" => envelope.evidence_sha256 = zeros,
        "observation-key" => envelope.observation_key = zeros,
        "payload-spaced" => envelope.payload.insert(0, ' '),
        "subject-key" => envelope.subject_key.push('x'),
        "scheduled-zone" => {
            envelope.scheduled_for = shifted(envelope.scheduled_for, seoul, Duration::ZERO);
        }
        "observed-later" => {
            envelope.observed_at = shifted(envelope.observed_at, UtcOffset::UTC, Duration::HOUR);
        }
        "payload-upper" => envelope.payload_sha256.make_ascii_uppercase(),
        "collector-empty" => envelope.collector_instance.clear(),
        other => panic!("unknown tamper {other}"),
    }
}

fn wraps(go: &str, rust: &str) -> bool {
    let mut remaining = go;
    rust.split(": ").all(|segment| {
        remaining.find(segment).is_some_and(|at| {
            remaining = &remaining[at + segment.len()..];
            true
        })
    })
}

fn verdict(what: &str, go: &str, rust: Result<(), ObservationError>) -> Option<String> {
    match rust {
        Ok(()) if go.is_empty() => None,
        Err(error) if !go.is_empty() && wraps(go, error.message()) => None,
        Ok(()) => Some(format!("{what}: Go rejected with {go:?}, Rust accepted")),
        Err(error) => Some(format!("{what}: Go {go:?}, Rust {:?}", error.message())),
    }
}

fn compare_rejection(golden: &Golden, outcome: Result<Envelope, ObservationError>) -> Vec<String> {
    match outcome {
        Ok(_) => vec![format!(
            "Go rejected with {:?}, Rust accepted",
            golden.error
        )],
        Err(error) if error.message().starts_with("decode ") => Vec::new(),
        Err(error) => verdict("prepare", &golden.error, Err(error))
            .into_iter()
            .collect(),
    }
}

fn compare_tampers(golden: &Golden, envelope: &Envelope) -> Vec<String> {
    let mut failures = Vec::new();
    for (name, expected) in &golden.tampers {
        let mut changed = envelope.clone();
        tamper(name, &mut changed);
        failures.extend(verdict(
            &format!("{name} validate_prepared"),
            &expected.validate_prepared,
            changed.validate_prepared(),
        ));
        let validated = changed.validate_and_canonical_payload().map(drop);
        failures.extend(verdict(
            &format!("{name} validate"),
            &expected.validate,
            validated,
        ));
    }
    failures
}

fn compare(golden: &Golden, outcome: Result<Envelope, ObservationError>) -> Vec<String> {
    if RUST_REJECTS.contains(&golden.name.as_str()) {
        return outcome
            .is_ok()
            .then(|| "intended rejection accepted".to_owned())
            .into_iter()
            .collect();
    }
    let Some(expected) = &golden.prepared else {
        return compare_rejection(golden, outcome);
    };
    match outcome {
        Err(error) => vec![format!(
            "Go accepted, Rust rejected with {:?}",
            error.message()
        )],
        Ok(envelope) if prepared(&envelope) != *expected => {
            vec![format!(
                "prepared differs: Go {expected:?}, Rust {:?}",
                prepared(&envelope)
            )]
        }
        Ok(envelope) => compare_tampers(golden, &envelope),
    }
}

#[test]
fn envelopes_match_go() {
    let goldens: Vec<Golden> = GOLDEN
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden row"))
        .collect();
    let cases: Vec<Case> = CORPUS
        .lines()
        .map(|line| serde_json::from_str(line).expect("corpus row"))
        .collect();
    assert_eq!(goldens.len(), cases.len());
    let mut failures = Vec::new();
    for (case, golden) in cases.into_iter().zip(&goldens) {
        assert_eq!(case.name, golden.name);
        let outcome = case.envelope.envelope().prepare();
        failures.extend(
            compare(golden, outcome)
                .into_iter()
                .map(|failure| format!("{}: {failure}", golden.name)),
        );
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn base(name: &str) -> Envelope {
    CORPUS
        .lines()
        .map(|line| serde_json::from_str::<Case>(line).expect("corpus row"))
        .find(|case| case.name == name)
        .expect("base case")
        .envelope
        .envelope()
}

#[test]
fn oversized_raw_payload_is_too_large() {
    let mut envelope = base("community/base");
    envelope.payload = format!("{{\"pad\":\"{}\"}}", "a".repeat(1 << 20));
    assert!(matches!(
        envelope.prepare(),
        Err(ObservationError::PayloadTooLarge(_))
    ));
}

#[test]
fn shorts_list_over_one_thousand_videos_is_rejected() {
    let mut envelope = base("shorts/base");
    let videos: Vec<String> = (0..1001)
        .map(|index| format!("{{\"video_id\":\"s{index}\",\"channel_id\":\"UC1\",\"title\":\"\"}}"))
        .collect();
    envelope.payload = format!(
        "{{\"channel_id\":\"UC1\",\"videos\":[{}],\"coverage\":{{\"channel_id\":\"UC1\",\"max_results\":30,\"exhausted\":true}}}}",
        videos.join(",")
    );
    let error = envelope.prepare().expect_err("1001 videos");
    assert_eq!(error.message(), "video count exceeds 1000");
}
