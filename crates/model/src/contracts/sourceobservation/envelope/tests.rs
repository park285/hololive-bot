use std::assert_matches;
use std::collections::BTreeMap;

use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;
use time::{Duration, UtcOffset};

use super::Envelope;
use crate::contracts::sourceobservation::{
    Completeness, Continuity, LeaseProof, ObservationError, ObservationKind, Provider,
};

const CORPUS: &str = include_str!("testdata/envelopes.jsonl");

const ACCEPTED: [&str; 38] = [
    "community/base",
    "videos/base",
    "shorts/base",
    "live2/base",
    "live3/base",
    "profile/base",
    "photo/base",
    "schedule/base",
    "chcheck/base",
    "vidcheck/base",
    "live3/relocated",
    "live3/observed-six-hours-before",
    "live3/partial-unexhausted",
    "live2/sessions.0.title=\" padded\\n\"",
    "live2/sessions=null",
    "photo/url:HTTPS://i.ytimg.com/x",
    "photo/url:https://i.ytimg.com:/x",
    "photo/url:https://[::1]/x",
    "photo/url:https://[::1]:8443/x",
    "photo/url:https://[fe80::1%25en0]/x",
    "photo/url:https://[::ffff:1.2.3.4]/x",
    "photo/url:https://i.ytimg.com/x?%zz",
    "photo/url:https://i.ytimg.com/x#ok%20",
    "photo/url:https://%C3%A9.com/x",
    "photo/url:https://é.com/x",
    "photo/url:https://i.ytimg.com/a b",
    "photo/url:https://i.ytimg.com/x#a\u{0001}",
    "photo/url:https://exa_mple.com/",
    "photo/url:https://ex%25ample.com/",
    "photo/url:https://i.ytimg.com?x",
    "photo/url:https://i.ytimg.com",
    "photo/url:https://[fe80::1%25en%200]/x",
    "photo/url:https://[fe80::1%25é]/x",
    "photo/url:https://h:/",
    "community/like-count-float",
    "community/like-count-null",
    "community/published-null",
    "videos/env:completeness=\"UNKNOWN\"",
];

const EXTRA_ACCEPTED: [&str; 8] = [
    "schedule/env:no-source-event",
    "chcheck/page",
    "chcheck/known-with-empty-reason",
    "chcheck/unknown",
    "vidcheck/waiting",
    "vidcheck/unknown",
    "community/env:null-posts",
    "community/env:null-cursor",
];

const TRAILING_ACCEPTED: [&str; 2] = [
    "community/env:trailing-space",
    "community/env:ten-fraction-digits",
];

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

fn is_accepted(name: &str) -> bool {
    ACCEPTED.contains(&name) || EXTRA_ACCEPTED.contains(&name) || TRAILING_ACCEPTED.contains(&name)
}

fn is_lower_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn shifted(at: Timestamp, offset: UtcOffset, by: Duration) -> Timestamp {
    Timestamp::new((at.get() + by).to_offset(offset)).expect("shifted time stays in range")
}

fn check_payload_tampers(name: &str, envelope: &Envelope) {
    let mut payload_hash = envelope.clone();
    payload_hash.payload_sha256 = "0".repeat(64);
    assert!(
        payload_hash.validate_prepared().is_err()
            && payload_hash.validate_and_canonical_payload().is_err(),
        "{name} payload-sha256"
    );

    let mut payload_upper = envelope.clone();
    payload_upper.payload_sha256.make_ascii_uppercase();
    assert!(
        payload_upper.payload_sha256 == envelope.payload_sha256
            || payload_upper.validate_prepared().is_err(),
        "{name} payload-upper"
    );

    let mut spaced = envelope.clone();
    spaced.payload.insert(0, ' ');
    assert!(
        spaced.validate_prepared().is_err() && spaced.validate_and_canonical_payload().is_ok(),
        "{name} payload-spaced"
    );
}

type EnvelopeMutator = (&'static str, fn(&mut Envelope));

fn check_identity_and_time_tampers(name: &str, envelope: &Envelope) {
    let mutators: [EnvelopeMutator; 5] = [
        ("scope-sha256", |e| e.scope_sha256 = "0".repeat(64)),
        ("evidence-sha256", |e| e.evidence_sha256 = "0".repeat(64)),
        ("observation-key", |e| e.observation_key = "0".repeat(64)),
        ("subject-key", |e| e.subject_key.push('x')),
        ("collector-empty", |e| e.collector_instance.clear()),
    ];
    for (label, mutate) in mutators {
        let mut changed = envelope.clone();
        mutate(&mut changed);
        assert!(
            changed.validate_and_canonical_payload().is_err(),
            "{name} {label}"
        );
    }

    let seoul = UtcOffset::from_hms(9, 0, 0).expect("valid offset");
    let mut scheduled_zone = envelope.clone();
    scheduled_zone.scheduled_for = shifted(scheduled_zone.scheduled_for, seoul, Duration::ZERO);
    let mut observed_later = envelope.clone();
    observed_later.observed_at =
        shifted(observed_later.observed_at, UtcOffset::UTC, Duration::HOUR);
    assert!(
        scheduled_zone.validate_prepared().is_ok()
            && scheduled_zone.validate_and_canonical_payload().is_ok()
            && observed_later.validate_prepared().is_ok(),
        "{name} timestamp shifts"
    );
}

fn check_accepted_envelope(name: &str, envelope: &Envelope) {
    let valid_hashes = is_lower_hex64(&envelope.payload_sha256)
        && is_lower_hex64(&envelope.scope_sha256)
        && is_lower_hex64(&envelope.evidence_sha256);
    let normalized_times = envelope.scheduled_for == envelope.scheduled_for.utc()
        && envelope.observed_at == envelope.observed_at.utc();
    assert!(
        valid_hashes
            && normalized_times
            && envelope.validate_prepared().is_ok()
            && envelope.validate_and_canonical_payload().is_ok(),
        "{name}"
    );
    if name.ends_with("/base") {
        check_payload_tampers(name, envelope);
        check_identity_and_time_tampers(name, envelope);
    }
}

#[test]
fn envelope_corpus_enforces_validation_digests_and_tamper_checks() {
    let mut accepted_count = 0;
    let mut rejected_count = 0;
    for line in CORPUS.lines() {
        let case: Case = serde_json::from_str(line).expect("corpus row");
        let outcome = case.envelope.envelope().prepare();
        if is_accepted(&case.name) {
            let envelope = outcome.unwrap_or_else(|error| panic!("{}: {error}", case.name));
            check_accepted_envelope(&case.name, &envelope);
            accepted_count += 1;
        } else {
            assert!(outcome.is_err(), "{}: expected rejection", case.name);
            rejected_count += 1;
        }
    }
    assert_eq!(
        accepted_count,
        ACCEPTED.len() + EXTRA_ACCEPTED.len() + TRAILING_ACCEPTED.len()
    );
    assert!(rejected_count > 100);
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
    assert_matches!(
        envelope.prepare(),
        Err(ObservationError::PayloadTooLarge(_))
    );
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
