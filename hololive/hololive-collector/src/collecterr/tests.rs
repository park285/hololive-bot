use std::io;
use std::time::Duration;

use serde::Deserialize;

use super::{CollectError, RetryHint, RetryHintKind, sanitize_detail, transient_sqlstate};
use hololive_shared::contracts::sourceobservation::{CollectionErrorCode, FailureClass};

const GOLDEN: &str = include_str!("testdata/go.jsonl");

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Row {
    Retry(RetryRow),
    Sanitize(SanitizeRow),
    Diagnostic(DiagnosticRow),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryRow {
    input: String,
    kind: String,
    #[serde(default)]
    after_ms: u64,
    #[serde(default)]
    at: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SanitizeRow {
    input: String,
    output: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DiagnosticRow {
    code: CollectionErrorCode,
    class: FailureClass,
    message: String,
    diagnostic_code: CollectionErrorCode,
    diagnostic_class: FailureClass,
    detail: String,
    unclassified: bool,
}

fn rows() -> impl Iterator<Item = Row> {
    GOLDEN
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden row"))
}

fn check_retry(row: &RetryRow) {
    let hint = RetryHint::parse_retry_after(&row.input);
    let at = hint.instant().map_or_else(String::new, |at| at.to_string());
    let after = hint.delay().map_or(0, |delay| {
        u64::try_from(delay.as_millis()).expect("bounded delay")
    });
    let got = (hint.kind().as_str(), after, at.as_str());
    let want = (row.kind.as_str(), row.after_ms, row.at.as_str());
    assert_eq!(got, want, "{:?}", row.input);
}

fn check_sanitize(row: &SanitizeRow) {
    let want = row.output.replace('\0', "\u{FFFD}");
    assert_eq!(sanitize_detail(&row.input), want, "{:?}", row.input);
}

fn check_diagnostic(row: &DiagnosticRow) {
    let error = CollectError::new(row.code, row.class, row.message.clone());
    let diagnostic = error.diagnostic();
    assert_eq!(
        error.is_unclassified(),
        row.unclassified,
        "{:?}",
        row.message
    );
    if row.message.contains('\0') {
        assert_eq!(diagnostic.code(), error.code(), "{:?}", row.message);
        assert!(diagnostic.detail().ends_with("nul\u{FFFD}inside"));
        return;
    }
    let got = (diagnostic.code(), diagnostic.class(), diagnostic.detail());
    let want = (
        row.diagnostic_code,
        row.diagnostic_class,
        row.detail.as_str(),
    );
    assert_eq!(got, want, "{:?}", row.message);
}

#[test]
fn retry_sanitize_and_diagnostics_match_go() {
    for row in rows() {
        match row {
            Row::Retry(row) => check_retry(&row),
            Row::Sanitize(row) => check_sanitize(&row),
            Row::Diagnostic(row) => check_diagnostic(&row),
        }
    }
}

#[test]
fn retry_hints_reject_unaligned_and_empty_payloads() {
    assert_eq!(RetryHint::after(Duration::ZERO), None);
    assert_eq!(RetryHint::after(Duration::from_micros(1500)), None);
    let hint = RetryHint::after(Duration::from_millis(1500)).expect("aligned");
    assert_eq!(hint.kind(), RetryHintKind::After);
    assert_eq!(RetryHint::DEFAULT.kind().as_str(), "DEFAULT");
}

#[test]
fn foreign_errors_classify_like_go() {
    let reset = CollectError::classify(io::Error::from(io::ErrorKind::ConnectionReset));
    assert_eq!(
        (reset.code(), reset.class()),
        (
            CollectionErrorCode::CollectionFailed,
            FailureClass::Transient
        )
    );
    let eof = CollectError::classify(io::Error::from(io::ErrorKind::UnexpectedEof));
    assert!(!eof.is_unclassified());
    let socket_deadline = CollectError::classify(io::Error::from(io::ErrorKind::TimedOut));
    assert!(socket_deadline.is_unclassified());
    assert_eq!(
        socket_deadline.code(),
        CollectionErrorCode::InternalInvariant
    );
    let nested = io::Error::other(io::Error::from(io::ErrorKind::ConnectionRefused));
    assert!(!CollectError::classify(nested).is_unclassified());
    let unknown = CollectError::classify("boom");
    assert!(unknown.is_unclassified());
    assert_eq!(unknown.to_string(), "boom");
}

#[tokio::test]
async fn elapsed_timers_classify_as_timeouts() {
    let elapsed = tokio::time::timeout(Duration::ZERO, std::future::pending::<()>())
        .await
        .expect_err("pending future times out");
    let timeout = CollectError::classify(elapsed);
    assert_eq!(
        (timeout.code(), timeout.class()),
        (
            CollectionErrorCode::CollectionTimeout,
            FailureClass::Timeout
        )
    );
}

#[derive(Debug)]
struct Context(CollectError);

impl std::fmt::Display for Context {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("request holodex live")
    }
}

impl std::error::Error for Context {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

#[test]
fn typed_errors_survive_wrapping_and_retry_hints() {
    let hint = RetryHint::after(Duration::from_secs(12)).expect("aligned");
    let typed = CollectError::new(
        CollectionErrorCode::Cooldown,
        FailureClass::Cooldown,
        "slow down",
    )
    .with_retry(hint);
    let wrapped = CollectError::classify(Context(typed));
    assert_eq!(
        (wrapped.code(), wrapped.retry()),
        (CollectionErrorCode::Cooldown, hint)
    );
    assert_eq!(
        wrapped.diagnostic().detail(),
        "request holodex live: slow down"
    );
    let direct = CollectError::new(CollectionErrorCode::Cooldown, FailureClass::Cooldown, "x");
    assert_eq!(
        CollectError::classify(direct).code(),
        CollectionErrorCode::Cooldown
    );
}

#[test]
fn redaction_replaces_the_whole_chain_and_keeps_the_kind() {
    let source = io::Error::new(io::ErrorKind::ConnectionReset, "reset by key=secret");
    let typed = CollectError::wrap(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
        Context(CollectError::classify(source)),
    );
    let hint = RetryHint::after(Duration::from_secs(1)).expect("aligned");
    let redacted = typed
        .with_retry(hint)
        .redacted(|text| text.replace("secret", "[redacted]"));
    assert_eq!(
        redacted.to_string(),
        "request holodex live: reset by key=[redacted]"
    );
    assert!(std::error::Error::source(&redacted).is_none());
    assert_eq!(
        (redacted.code(), redacted.retry()),
        (CollectionErrorCode::CollectionFailed, hint)
    );
    let unclassified =
        CollectError::unclassified("tls secret").redacted(|text| text.replace("secret", "x"));
    assert!(unclassified.is_unclassified());
    assert_eq!(unclassified.diagnostic().detail(), "tls x");
}

#[test]
fn postgres_connection_states_are_transient() {
    let states = [
        "57P01", "57P02", "57P03", "08000", "08006", "57P04", "40001", "57014",
    ];
    let transient: Vec<bool> = states
        .iter()
        .map(|state| transient_sqlstate(state))
        .collect();
    assert_eq!(
        transient,
        [true, true, true, true, true, false, false, false]
    );
}
