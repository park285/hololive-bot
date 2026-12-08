use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_shared::contracts::sourceobservation::{ObservationKind, sha256_hex};
use hololive_shared::sha256::Sha256;
use serde::Serialize;

use super::{
    Error, Invalid, MAX_REASON_COUNT, MAX_TARGET_COUNT, Projection, TargetReason, TargetSpec,
};

const MAX_SUBJECT_BYTES: usize = 256;
const MAX_REASON_KIND_BYTES: usize = 128;
const MAX_REASON_KEY_BYTES: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Normalized {
    pub(super) targets: Vec<TargetSpec>,
    pub(super) reasons: Vec<TargetReason>,
    pub(super) sha256: String,
}

type Identity = (String, ObservationKind);
type Seen = HashMap<Identity, TargetSpec>;
type NormalizedTargets = (Vec<TargetSpec>, Seen);

#[derive(Serialize)]
struct HashTarget<'a> {
    subject_key: &'a str,
    observation_kind: &'static str,
    priority: i16,
    poll_interval_ms: i64,
    enabled: bool,
}

pub(super) const fn validate_counts(targets: usize, reasons: usize) -> Result<(), Invalid> {
    if targets > MAX_TARGET_COUNT {
        return Err(Invalid::TargetCount);
    }
    if reasons > MAX_REASON_COUNT {
        return Err(Invalid::ReasonCount);
    }
    Ok(())
}

pub(super) fn normalize(projection: Projection) -> Result<Normalized, Error> {
    validate_counts(projection.targets.len(), projection.reasons.len())?;
    let (targets, seen) = normalize_targets(projection.targets)?;
    let reasons = normalize_reasons(projection.reasons, &seen)?;
    let sha256 = hash_targets(&targets)?;
    Ok(Normalized {
        targets,
        reasons,
        sha256,
    })
}

fn normalize_targets(targets: Vec<TargetSpec>) -> Result<NormalizedTargets, Invalid> {
    let mut seen: Seen = HashMap::with_capacity(targets.len());
    let mut normalized = Vec::with_capacity(targets.len());
    for (index, mut target) in targets.into_iter().enumerate() {
        trim_in_place(&mut target.subject_key);
        target.not_before = target.not_before.map(truncate_micros);
        validate_target(&target, index)?;
        let identity = (target.subject_key.clone(), target.kind);
        match seen.get(&identity) {
            Some(previous) if *previous != target => {
                return Err(Invalid::Conflict {
                    subject_key: target.subject_key,
                    kind: target.kind,
                });
            }
            Some(_) => {}
            None => {
                seen.insert(identity, target.clone());
                normalized.push(target);
            }
        }
    }
    normalized.sort_by(|left, right| {
        (left.subject_key.as_str(), left.kind.as_str())
            .cmp(&(right.subject_key.as_str(), right.kind.as_str()))
    });
    Ok((normalized, seen))
}

fn validate_target(target: &TargetSpec, index: usize) -> Result<(), Invalid> {
    if target.subject_key.is_empty() || target.subject_key.len() > MAX_SUBJECT_BYTES {
        return Err(Invalid::Subject(index));
    }
    if !(0..=100).contains(&target.priority) {
        return Err(Invalid::Priority(index));
    }
    if invalid_poll_interval(target.poll_interval) {
        return Err(Invalid::PollInterval(index));
    }
    Ok(())
}

fn invalid_poll_interval(interval: Duration) -> bool {
    interval < Duration::from_secs(1)
        || interval > Duration::from_hours(24)
        || !interval.subsec_nanos().is_multiple_of(1_000_000)
}

fn trim_in_place(value: &mut String) {
    let trimmed = value.trim();
    if trimmed.len() != value.len() {
        *value = trimmed.to_owned();
    }
}

pub(super) fn truncate_micros(at: SystemTime) -> SystemTime {
    at.duration_since(UNIX_EPOCH).map_or(at, |since| {
        UNIX_EPOCH + Duration::from_micros(u64::try_from(since.as_micros()).unwrap_or(u64::MAX))
    })
}

fn normalize_reasons(
    reasons: Vec<TargetReason>,
    targets: &Seen,
) -> Result<Vec<TargetReason>, Invalid> {
    let mut seen = HashSet::with_capacity(reasons.len());
    let mut normalized = Vec::with_capacity(reasons.len());
    for (index, mut reason) in reasons.into_iter().enumerate() {
        trim_in_place(&mut reason.subject_key);
        trim_in_place(&mut reason.reason_kind);
        trim_in_place(&mut reason.reason_key);
        if !targets.contains_key(&(reason.subject_key.clone(), reason.kind)) {
            return Err(Invalid::ReasonTarget(index));
        }
        if invalid_reason_bounds(&reason) {
            return Err(Invalid::ReasonBounds(index));
        }
        if seen.insert(reason.clone()) {
            normalized.push(reason);
        }
    }
    normalized.sort_by(|left, right| reason_order(left).cmp(&reason_order(right)));
    Ok(normalized)
}

fn reason_order(reason: &TargetReason) -> (&str, &str, &str, &str) {
    (
        &reason.subject_key,
        reason.kind.as_str(),
        &reason.reason_kind,
        &reason.reason_key,
    )
}

const fn invalid_reason_bounds(reason: &TargetReason) -> bool {
    reason.reason_kind.is_empty()
        || reason.reason_kind.len() > MAX_REASON_KIND_BYTES
        || reason.reason_key.is_empty()
        || reason.reason_key.len() > MAX_REASON_KEY_BYTES
}

pub(super) fn poll_interval_ms(interval: Duration) -> i64 {
    i64::try_from(interval.as_millis()).unwrap_or(i64::MAX)
}

pub(super) fn hash_targets(targets: &[TargetSpec]) -> Result<String, Invalid> {
    let input: Vec<HashTarget<'_>> = targets
        .iter()
        .map(|target| HashTarget {
            subject_key: &target.subject_key,
            observation_kind: target.kind.as_str(),
            priority: target.priority,
            poll_interval_ms: poll_interval_ms(target.poll_interval),
            enabled: target.enabled,
        })
        .collect();
    let encoded = serde_json::to_vec(&input).map_err(|_| Invalid::HashEncoding)?;
    Ok(sha256_hex(&encoded))
}

pub(super) fn hash_reasons(reasons: &[TargetReason]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for reason in reasons {
        for field in [
            reason.subject_key.as_str(),
            reason.kind.as_str(),
            &reason.reason_kind,
            &reason.reason_key,
        ] {
            hash.update(&(field.len() as u64).to_be_bytes());
            hash.update(field.as_bytes());
        }
    }
    hash.finish()
}
