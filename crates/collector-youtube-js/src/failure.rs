use std::time::Duration;

use hololive_collector_core::collecterr::{CollectError, RetryHint, sanitize_detail};
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};
use hololive_shared::rfc3339::Timestamp;
use hololive_shared::strictjson;
use serde::Deserialize;

use super::limits::{CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS, PROTOCOL_VERSION};

const MAX_FAILURE_MESSAGE_BYTES: usize = 512;
const MAX_AFTER_MILLIS: i64 = i64::MAX / 1_000_000;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ErrorBody {
    protocol_version: i16,
    error: Failure,
    schedule_lookups: Option<i64>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Failure {
    code: String,
    class: String,
    retry: RetryWire,
    message: String,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RetryWire {
    kind: String,
    after_ms: i64,
    at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RetryKind {
    Default,
    After,
    At,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Tuple {
    class: &'static str,
    statuses: &'static [u16],
    code: CollectionErrorCode,
    mapped_class: FailureClass,
}

const fn tuple(
    class: &'static str,
    statuses: &'static [u16],
    code: CollectionErrorCode,
    mapped_class: FailureClass,
) -> Tuple {
    Tuple {
        class,
        statuses,
        code,
        mapped_class,
    }
}

const MISMATCH: CollectionErrorCode = CollectionErrorCode::HelperProtocolMismatch;
const PROTOCOL: FailureClass = FailureClass::Protocol;

fn failure_tuple(code: &str) -> Option<Tuple> {
    use CollectionErrorCode as Code;
    use FailureClass as Class;
    Some(match code {
        "invalid_request" => tuple("PROTOCOL", &[400, 404], MISMATCH, PROTOCOL),
        "request_too_large" => tuple("PROTOCOL", &[413], MISMATCH, PROTOCOL),
        "helper_not_ready" => tuple("PROTOCOL", &[503], MISMATCH, PROTOCOL),
        "helper_busy" => tuple("TRANSIENT", &[503], Code::HelperBusy, Class::Transient),
        "collection_canceled" => tuple(
            "CANCELED",
            &[408],
            Code::CollectionCanceled,
            Class::Canceled,
        ),
        "collection_timeout" => tuple(
            "TIMEOUT",
            &[408, 504],
            Code::CollectionTimeout,
            Class::Timeout,
        ),
        "cooldown" => tuple("COOLDOWN", &[429], Code::Cooldown, Class::Cooldown),
        "parser_drift" => tuple(
            "DATA_CONTRACT",
            &[422],
            Code::ParserDrift,
            Class::DataContract,
        ),
        "configuration_error" => tuple(
            "CONFIGURATION",
            &[502],
            Code::Configuration,
            Class::Configuration,
        ),
        "response_too_large" => tuple(
            "RESOURCE_LIMIT",
            &[422],
            Code::ResponseTooLarge,
            Class::ResourceLimit,
        ),
        "helper_protocol_mismatch" => tuple("PROTOCOL", &[409], MISMATCH, PROTOCOL),
        "helper_internal_invariant" => {
            tuple("INTERNAL", &[500], Code::InternalInvariant, Class::Internal)
        }
        "collection_failed" => tuple(
            "TRANSIENT",
            &[502],
            Code::CollectionFailed,
            Class::Transient,
        ),
        _ => return None,
    })
}

fn retry_kind(code: &str, kind: &str) -> Option<RetryKind> {
    match (code, kind) {
        (_, "default") => Some(RetryKind::Default),
        ("helper_busy" | "cooldown", "after") => Some(RetryKind::After),
        ("cooldown", "at") => Some(RetryKind::At),
        _ => None,
    }
}

#[derive(Debug)]
pub struct HelperFailure {
    pub error: CollectError,
    pub lookups: Option<u8>,
}

impl HelperFailure {
    const fn untrusted(error: CollectError) -> Self {
        Self {
            error,
            lookups: None,
        }
    }
}

pub fn helper_status_error(status: u16, payload: &[u8]) -> HelperFailure {
    let body: ErrorBody = match strictjson::decode(payload) {
        Ok(body) => body,
        Err(error) => {
            return HelperFailure::untrusted(protocol_mismatch(format!(
                "decode youtube.js helper error response: {error}"
            )));
        }
    };
    if body.protocol_version != PROTOCOL_VERSION {
        return HelperFailure::untrusted(protocol_mismatch(
            "youtube.js helper error protocol version mismatch",
        ));
    }
    let Some((mapped, retry)) = map_failure(status, &body.error) else {
        return HelperFailure::untrusted(protocol_mismatch(
            "youtube.js helper status/body tuple mismatch",
        ));
    };
    let Some(lookups) = trusted_lookups(body.schedule_lookups) else {
        return HelperFailure::untrusted(protocol_mismatch(
            "youtube.js helper error schedule lookups are outside the protocol limit",
        ));
    };
    let base = CollectError::new(
        mapped.code,
        mapped.mapped_class,
        format!(
            "youtube.js helper: {}",
            bounded_message(&body.error.message)
        ),
    );
    HelperFailure {
        error: apply_retry(base, retry, &body.error.retry),
        lookups: Some(lookups),
    }
}

fn map_failure(status: u16, failure: &Failure) -> Option<(Tuple, RetryKind)> {
    let mapped = failure_tuple(&failure.code)?;
    if mapped.class != failure.class || !mapped.statuses.contains(&status) {
        return None;
    }
    Some((mapped, retry_kind(&failure.code, &failure.retry.kind)?))
}

fn trusted_lookups(lookups: Option<i64>) -> Option<u8> {
    match lookups {
        None => Some(0),
        Some(count) => u8::try_from(count)
            .ok()
            .filter(|count| (1..=CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS).contains(count)),
    }
}

fn apply_retry(base: CollectError, kind: RetryKind, retry: &RetryWire) -> CollectError {
    match kind {
        RetryKind::Default if retry.after_ms == 0 && retry.at.is_empty() => base,
        RetryKind::Default => {
            protocol_mismatch("youtube.js helper default retry carries a payload")
        }
        RetryKind::After => match after_hint(retry) {
            Ok(hint) => base.with_retry(hint),
            Err(error) => error,
        },
        RetryKind::At => match at_hint(retry) {
            Ok(hint) => base.with_retry(hint),
            Err(error) => error,
        },
    }
}

fn after_hint(retry: &RetryWire) -> Result<RetryHint, CollectError> {
    if retry.after_ms <= 0 || !retry.at.is_empty() {
        return Err(protocol_mismatch(
            "youtube.js helper after retry is invalid",
        ));
    }
    u64::try_from(retry.after_ms)
        .ok()
        .filter(|_| retry.after_ms <= MAX_AFTER_MILLIS)
        .and_then(|millis| RetryHint::after(Duration::from_millis(millis)))
        .ok_or_else(|| {
            protocol_mismatch(
                "validate retry hint: AFTER requires a positive millisecond-aligned duration",
            )
        })
}

fn at_hint(retry: &RetryWire) -> Result<RetryHint, CollectError> {
    if retry.after_ms != 0 || retry.at.is_empty() {
        return Err(protocol_mismatch("youtube.js helper at retry is invalid"));
    }
    let at = retry.at.parse::<Timestamp>().ok().ok_or_else(|| {
        protocol_mismatch(format!(
            "youtube.js helper at retry is invalid: {:?} is not an RFC 3339 timestamp",
            retry.at
        ))
    })?;
    RetryHint::at(at).ok_or_else(|| protocol_mismatch("validate retry hint: timestamp is zero"))
}

pub fn protocol_mismatch(message: impl Into<String>) -> CollectError {
    CollectError::new(MISMATCH, PROTOCOL, message)
}

fn bounded_message(message: &str) -> String {
    let mut message = sanitize_detail(message);
    message.truncate(message.floor_char_boundary(MAX_FAILURE_MESSAGE_BYTES));
    if message.trim().is_empty() {
        return "helper failure".to_owned();
    }
    message
}

#[cfg(test)]
mod tests;
