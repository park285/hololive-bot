use std::io;
use std::time::Duration;

use hololive_db::postgres;
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};

use super::{
    CollectError, RetryHint, RetryHintKind, chain_text, sanitize_detail, transient_sqlstate,
};

#[test]
fn sanitize_detail_redacts_secrets_and_replaces_nul() {
    for (input, want) in [
        ("", ""),
        ("plain", "plain"),
        ("  spaced  ", "  spaced  "),
        ("nul\0byte", "nul\u{FFFD}byte"),
        (
            "Authorization: Bearer abc.def",
            "Authorization: ***REDACTED***",
        ),
        (
            "https://x.test/p?token=abc&x=1",
            "https://x.test/p?token=***REDACTED***&x=1",
        ),
        ("postgres://user:pw@h/db", "postgres://***REDACTED***@h/db"),
        ("password=hunter2 next", "password=***REDACTED*** next"),
    ] {
        assert_eq!(sanitize_detail(input), want, "{input:?}");
    }
}

#[test]
fn sanitize_detail_truncates_ascii_and_utf8_on_char_boundaries() {
    assert_eq!(sanitize_detail(&"x".repeat(2049)).len(), 2048);
    for (prefix, want_len) in [("", 2046), ("a", 2047), ("ab", 2048)] {
        let input = format!("{prefix}{}", "가".repeat(700));
        let sanitized = sanitize_detail(&input);
        assert!(sanitized.len() == want_len && sanitized.is_char_boundary(sanitized.len()));
    }
    let bearer_utf8 = format!("Bearer {}", "가".repeat(700));
    let sanitized_bearer = sanitize_detail(&bearer_utf8);
    assert!(sanitized_bearer.len() == 2047 && sanitized_bearer.starts_with("Bearer "));
}

#[test]
fn diagnostics_keep_durable_tuples_and_normalize_detail() {
    let cases = [
        (
            CollectionErrorCode::CollectionFailed,
            FailureClass::Transient,
            "temporary failure",
            "temporary failure",
        ),
        (
            CollectionErrorCode::CollectionFailed,
            FailureClass::Transient,
            "   ",
            "collection_failed",
        ),
        (
            CollectionErrorCode::ObservationCollision,
            FailureClass::DataContract,
            "duplicate key",
            "duplicate key",
        ),
    ];
    for (code, class, raw, want_detail) in cases {
        let error = CollectError::new(code, class, raw);
        let diagnostic = error.diagnostic();
        assert!(!error.is_unclassified());
        assert_eq!(
            (diagnostic.code(), diagnostic.class(), diagnostic.detail()),
            (code, class, want_detail)
        );
    }
    let nul = CollectError::new(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Transient,
        "nul\0inside",
    );
    assert!(nul.diagnostic().detail().ends_with("nul\u{FFFD}inside"));
}

#[test]
fn diagnostics_downgrade_invalid_code_class_combinations() {
    for (code, class) in [
        (
            CollectionErrorCode::CollectionFailed,
            FailureClass::DataContract,
        ),
        (
            CollectionErrorCode::CollectionFailed,
            FailureClass::Canceled,
        ),
        (
            CollectionErrorCode::ObservationCollision,
            FailureClass::Transient,
        ),
    ] {
        let invalid = CollectError::new(code, class, "mismatch");
        assert!(invalid.is_unclassified(), "{code:?} {class:?}");
        assert_eq!(
            (invalid.diagnostic().code(), invalid.diagnostic().class()),
            (
                CollectionErrorCode::InternalInvariant,
                FailureClass::Internal
            )
        );
    }
}

type RetryCase = (&'static str, &'static str, u64, &'static str);

const RETRY_AFTER: [RetryCase; 17] = [
    ("", "DEFAULT", 0, ""),
    (" 12 ", "AFTER", 12_000, ""),
    ("\t30\t", "AFTER", 30_000, ""),
    ("0", "DEFAULT", 0, ""),
    ("+5", "DEFAULT", 0, ""),
    ("1.5", "DEFAULT", 0, ""),
    ("2147483647", "AFTER", 2_147_483_647_000, ""),
    ("2147483648", "DEFAULT", 0, ""),
    (
        "Sun, 16 Aug 2026 12:00:30 GMT",
        "AT",
        0,
        "2026-08-16T12:00:30Z",
    ),
    (
        "Sunday, 16-Aug-26 12:00:30 GMT",
        "AT",
        0,
        "2026-08-16T12:00:30Z",
    ),
    ("Thu Aug  6 12:00:30 2026", "AT", 0, "2026-08-06T12:00:30Z"),
    ("Wed, 16 Aug 2026 12:00:30 GMT", "DEFAULT", 0, ""),
    ("sun, 16 aug 2026 12:00:30 GMT", "DEFAULT", 0, ""),
    ("Sun, 16 Aug 2026 12:00:30 UTC", "DEFAULT", 0, ""),
    ("Sun, 31 Feb 2026 12:00:30 GMT", "DEFAULT", 0, ""),
    ("Sun, 16 Aug 2026 24:00:00 GMT", "DEFAULT", 0, ""),
    ("not-a-date", "DEFAULT", 0, ""),
];

#[test]
fn retry_after_reads_delay_seconds_or_an_http_date() {
    for (input, kind, after_ms, at) in RETRY_AFTER {
        let hint = RetryHint::parse_retry_after(input);
        let (got_kind, got_after, got_at) = match hint.kind() {
            RetryHintKind::Default => ("DEFAULT", 0, String::new()),
            RetryHintKind::After(delay) => (
                "AFTER",
                u64::try_from(delay.as_millis()).expect("bounded delay"),
                String::new(),
            ),
            RetryHintKind::At(at) => ("AT", 0, at.to_string()),
        };
        assert_eq!(
            (got_kind, got_after, got_at.as_str()),
            (kind, after_ms, at),
            "{input:?}"
        );
    }
}

#[test]
fn retry_hints_reject_unaligned_and_empty_payloads() {
    assert_eq!(RetryHint::after(Duration::ZERO), None);
    assert_eq!(RetryHint::after(Duration::from_micros(1500)), None);
    let hint = RetryHint::after(Duration::from_millis(1500)).expect("aligned");
    assert_eq!(
        hint.kind(),
        RetryHintKind::After(Duration::from_millis(1500))
    );
    assert_eq!(RetryHint::DEFAULT.kind(), RetryHintKind::Default);
}

#[test]
fn foreign_errors_classify_by_io_kind() {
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

#[derive(Debug, thiserror::Error)]
#[error("acquire collection job lease")]
struct Database(#[source] postgres::Error);

#[test]
fn postgres_limits_classify_as_timeouts_and_lost_connections_stay_unclassified() {
    for source in [
        postgres::Error::AcquireTimeout,
        postgres::Error::ConnectTimeout,
        postgres::Error::DeadlineExceeded,
    ] {
        let timeout = CollectError::describe(&Database(source));
        assert_eq!(
            (timeout.code(), timeout.class()),
            (
                CollectionErrorCode::CollectionTimeout,
                FailureClass::Timeout
            ),
            "{timeout}"
        );
    }
    for source in [postgres::Error::PoolClosed, postgres::Error::Discarded] {
        let other = CollectError::describe(&Database(source));
        assert!(other.is_unclassified(), "{other}");
    }
}

#[derive(Debug, thiserror::Error)]
#[error("request holodex live")]
struct Context(#[source] CollectError);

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

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct ServerReport(&'static str);

#[derive(Debug, thiserror::Error)]
#[error("db error")]
struct Driver(#[source] ServerReport);

#[derive(Debug, thiserror::Error)]
#[error("postgres: ERROR: duplicate key (SQLSTATE 23505)")]
struct Rejected(#[source] Driver);

#[derive(Debug, thiserror::Error)]
enum Layered {
    #[error("{0}")]
    Lost(#[source] ServerReport),
    #[error("{operation}: {source}")]
    Db {
        operation: &'static str,
        #[source]
        source: Rejected,
    },
    #[error("{cause}; roll back: {rollback}")]
    Rollback {
        #[source]
        cause: Box<Self>,
        rollback: postgres::Error,
    },
}

fn rejected(report: &'static str) -> Layered {
    Layered::Db {
        operation: "publish batch",
        source: Rejected(Driver(ServerReport(report))),
    }
}

fn assert_chain(error: Layered, want: &str) {
    assert_eq!(chain_text(&error), want);
    assert_eq!(CollectError::describe(&error).to_string(), want);
    assert_eq!(CollectError::classify(error).diagnostic().detail(), want);
}

#[test]
fn a_transparent_wrapper_names_its_cause_once() {
    assert_chain(
        Layered::Lost(ServerReport("collection job fence was lost")),
        "collection job fence was lost",
    );
}

#[test]
fn a_database_rejection_names_its_cause_once() {
    assert_chain(
        rejected("ERROR: duplicate key"),
        "publish batch: postgres: ERROR: duplicate key (SQLSTATE 23505): db error",
    );
}

#[test]
fn a_failed_rollback_names_the_cause_and_the_rollback_once() {
    assert_chain(
        Layered::Rollback {
            cause: Box::new(rejected("ERROR: duplicate key")),
            rollback: postgres::Error::PoolClosed,
        },
        "publish batch: postgres: ERROR: duplicate key (SQLSTATE 23505); \
         roll back: postgres: pool is closed: db error",
    );
}

#[test]
fn a_deeper_source_adds_only_what_follows_the_known_lines() {
    assert_chain(
        rejected("ERROR: duplicate key\nDETAIL: Key (id)=(1) already exists.\nHINT: Use upsert."),
        "publish batch: postgres: ERROR: duplicate key (SQLSTATE 23505): db error: \
         DETAIL: Key (id)=(1) already exists.\nHINT: Use upsert.",
    );
}

#[test]
fn a_multi_line_detail_is_kept_whole() {
    assert_chain(
        rejected(
            "ERROR: duplicate key\nDETAIL: Failing row contains (1, first line\nkey\n\nlast line).\nHINT: h",
        ),
        "publish batch: postgres: ERROR: duplicate key (SQLSTATE 23505): db error: \
         DETAIL: Failing row contains (1, first line\nkey\n\nlast line).\nHINT: h",
    );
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
