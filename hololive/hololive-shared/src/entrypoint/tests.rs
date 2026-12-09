use std::io;

use super::{CHECK_WORKER_PROFILE_FLAG, file_logger, report, worker_profile_check};
use crate::failure::{Context, Failure, render};
use crate::settings::{LogLevel, LoggingSettings};

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn worker_profile_check_only_handles_the_lone_flag() {
    let mut stderr = Vec::new();
    for other in [
        &[][..],
        &["--check-worker-profile", "extra"][..],
        &["--startup-timeout=5s"][..],
    ] {
        assert_eq!(
            worker_profile_check(&args(other), &mut stderr, "collector", || Ok(())),
            None
        );
    }
    assert_eq!(stderr, Vec::<u8>::new());
    assert_eq!(
        worker_profile_check(
            &args(&[CHECK_WORKER_PROFILE_FLAG]),
            &mut stderr,
            "collector",
            || Ok(())
        ),
        Some(0)
    );
    assert_eq!(
        String::from_utf8_lossy(&stderr),
        "collector worker profile valid\n"
    );
}

#[test]
fn worker_profile_failures_print_the_whole_chain() {
    let mut stderr = Vec::new();
    let code = worker_profile_check(
        &args(&[CHECK_WORKER_PROFILE_FLAG]),
        &mut stderr,
        "collector",
        || {
            Err(Failure::new(
                "collection.lease_ttl_ms must be in 1..2592000000",
            ))
            .context("load collector worker profile")
        },
    );
    assert_eq!(code, Some(1));
    assert_eq!(
        String::from_utf8_lossy(&stderr),
        "Failed to load collector worker profile: load collector worker profile: collection.lease_ttl_ms must be in 1..2592000000\n"
    );
}

#[test]
fn bootstrap_reports_redact_credentials() {
    let mut stderr = Vec::new();
    let error = Failure::wrap("connect", io::Error::other("password=hunter2"));
    assert_eq!(
        report(&mut stderr, "Failed to load collector config", &error),
        1
    );
    let text = String::from_utf8_lossy(&stderr);
    assert!(
        text.starts_with("Failed to load collector config: connect: password="),
        "{text}"
    );
    assert!(!text.contains("hunter2"), "{text}");
}

#[test]
fn logger_failures_preserve_context_chain() {
    let settings = LoggingSettings {
        level: LogLevel::Info,
        dir: "/nonexistent-log-dir-for-test".to_owned(),
        max_size_mb: 0,
        max_backups: 5,
        max_age_days: 30,
        compress: true,
    };
    let error = file_logger(&settings, "collector.log")
        .context("logger hook")
        .expect_err("invalid size");
    let rendered = render(&error);
    assert!(rendered.starts_with("logger hook: "), "{rendered}");
    assert!(std::error::Error::source(&error).is_some());
    assert!(
        std::error::Error::source(&error)
            .and_then(std::error::Error::source)
            .is_some()
    );
}
