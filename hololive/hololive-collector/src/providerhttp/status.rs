use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, FailureClass, Provider};

use crate::collecterr::{CollectError, RetryHint, RetryHintKind, sanitize_detail};

const REDACTED: &str = "[redacted]";

const fn classification(status: u16) -> (CollectionErrorCode, FailureClass) {
    match status {
        401 | 403 => (
            CollectionErrorCode::Configuration,
            FailureClass::Configuration,
        ),
        501 | 505 => (
            CollectionErrorCode::CollectionFailed,
            FailureClass::Protocol,
        ),
        408 | 425 | 500..600 => (
            CollectionErrorCode::CollectionFailed,
            FailureClass::Transient,
        ),
        _ => (
            CollectionErrorCode::CollectionFailed,
            FailureClass::Protocol,
        ),
    }
}

pub(super) fn map_status(
    provider: Provider,
    status: u16,
    retry_after: &str,
    diagnostic: &str,
) -> CollectError {
    let message = status_message(provider, status, diagnostic);
    let hint = RetryHint::parse_retry_after(retry_after);
    let cooldown = || {
        CollectError::new(
            CollectionErrorCode::Cooldown,
            FailureClass::Cooldown,
            message.clone(),
        )
        .with_retry(hint)
    };
    match status {
        429 => cooldown(),
        503 if hint.kind() != RetryHintKind::Default => cooldown(),
        _ => {
            let (code, class) = classification(status);
            CollectError::new(code, class, message)
        }
    }
}

fn status_message(provider: Provider, status: u16, diagnostic: &str) -> String {
    let message = format!("{} status {status}", provider.as_str());
    let diagnostic = sanitize_detail(diagnostic);
    if diagnostic.is_empty() {
        message
    } else {
        format!("{message}: {diagnostic}")
    }
}

pub(super) fn redact_request_text(text: &str, secrets: &[&str]) -> String {
    let mut text = strip_url_query(text);
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        text = text.replace(secret, REDACTED);
    }
    sanitize_detail(&text)
}

fn strip_url_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut skipping = false;
    for character in text.chars() {
        if character == '?' {
            skipping = true;
        } else if matches!(character, ' ' | '\t' | '"') {
            skipping = false;
        }
        if !skipping {
            out.push(character);
        }
    }
    out
}

pub(super) fn to_valid_utf8(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut invalid = false;
    for chunk in bytes.utf8_chunks() {
        if !chunk.valid().is_empty() {
            if invalid {
                out.push(char::REPLACEMENT_CHARACTER);
            }
            invalid = false;
            out.push_str(chunk.valid());
        }
        invalid |= !chunk.invalid().is_empty();
    }
    if invalid {
        out.push(char::REPLACEMENT_CHARACTER);
    }
    out
}
