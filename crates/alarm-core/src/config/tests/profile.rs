use std::time::Duration;

use hololive_shared::failure::render;
use tempfile::TempDir;
use workercontract::PROFILE_FILE_ENV;

use super::super::AlarmWorkerProfile;
use super::super::profile::load;
use super::{FIXTURE, env_with};

fn mutated(edits: &[(&str, &str)]) -> Result<AlarmWorkerProfile, String> {
    let mut raw = std::fs::read_to_string(FIXTURE).expect("fixture");
    for (old, new) in edits {
        assert!(raw.contains(old), "fixture lacks {old}");
        raw = raw.replacen(old, new, 1);
    }
    let dir = TempDir::new().expect("dir");
    let path = dir.path().join("profile.json");
    std::fs::write(&path, raw).expect("write profile");
    let path = path.to_string_lossy().into_owned();
    load(&env_with(&[(PROFILE_FILE_ENV, &path)])).map_err(|error| render(&error))
}

#[test]
fn the_fixture_decodes_into_a_typed_alarm_dispatch_policy() {
    let alarm = mutated(&[]).expect("fixture profile").alarm_dispatch;
    assert!(alarm.enabled && alarm.wakeup_enabled);
    assert_eq!(
        (
            alarm.attempt_timeout,
            alarm.lease,
            alarm.quarantine_threshold
        ),
        (
            Duration::from_secs(30),
            Duration::from_mins(1),
            Duration::from_mins(3)
        )
    );
    assert_eq!(
        (
            alarm.handoff_horizon,
            alarm.recovery_interval,
            alarm.poll_interval
        ),
        (
            Duration::from_mins(5),
            Duration::from_secs(30),
            Duration::from_secs(1)
        )
    );
    assert_eq!(
        (
            alarm.recovery_batch_size,
            alarm.max_batch,
            alarm.max_batches_per_wake
        ),
        (100, 50, 20)
    );
    assert_eq!(
        (alarm.idle_backoff_min, alarm.idle_backoff_max),
        (Duration::from_millis(250), Duration::from_secs(5))
    );
}

#[test]
fn the_fixture_decodes_into_a_typed_youtube_delivery_policy() {
    let profile = mutated(&[]).expect("fixture profile");
    let youtube = profile.youtube_delivery;
    assert_eq!(
        (youtube.workers, youtube.attempt_timeout, youtube.max_age),
        (4, Duration::from_secs(10), Duration::from_hours(2))
    );
    assert_eq!(
        (
            youtube.batch_size,
            youtube.max_retries,
            youtube.subscriber_lookup_parallelism
        ),
        (50, 3, 16)
    );
    assert_eq!(
        (youtube.revive_interval, youtube.revive_freshness_window),
        (Duration::from_mins(5), Duration::from_hours(1))
    );
    assert_eq!(youtube.cleanup_after, Duration::from_hours(168));
    assert!(youtube.enabled && youtube.cleanup_enabled && youtube.revive_enabled);
    profile
        .validate_production()
        .expect("both executors enabled");
}

type Edits = &'static [(&'static str, &'static str)];

const RULES: &[(Edits, &str)] = &[
    (
        &[("\"configured_workers\": 1", "\"configured_workers\": 2")],
        "alarm_dispatch currently requires exactly one scheduler worker",
    ),
    (
        &[("\"milliseconds\": 30000", "\"milliseconds\": 60000")],
        "alarm_dispatch attempt_timeout must be less than lease_ms",
    ),
    (
        &[("\"lease_ms\": 60000", "\"lease_ms\": 200000")],
        "alarm_dispatch quarantine_threshold_ms must be at least lease_ms",
    ),
    (
        &[(
            "\"handoff_horizon_ms\": 300000,",
            "\"handoff_horizon_ms\": 20000,",
        )],
        "alarm_dispatch handoff_horizon_ms must be at least attempt_timeout",
    ),
    (
        &[(
            "\"handoff_horizon_ms\": 300000\n",
            "\"handoff_horizon_ms\": 5000\n",
        )],
        "youtube_delivery handoff_horizon_ms must be at least attempt_timeout",
    ),
    (
        &[(
            "\"idle_backoff_min_ms\": 250",
            "\"idle_backoff_min_ms\": 6000",
        )],
        "alarm_dispatch idle backoff range is invalid",
    ),
    (
        &[("\"milliseconds\": 7200000", "\"milliseconds\": 3899999")],
        "youtube_delivery max_age must cover revive freshness plus interval",
    ),
    (
        &[(
            "\"recovery_interval_ms\": 30000",
            "\"recovery_interval_ms\": 518340000",
        )],
        "lease_ms plus recovery_interval_ms must be less than the Iris automatic replay horizon",
    ),
    (
        &[("\"max_batch\": 50", "\"max_batch\": 0")],
        "alarm_dispatch.max_batch must be positive",
    ),
    (
        &[("\"max_retries\": 3", "\"max_retries\": -1")],
        "youtube_delivery.max_retries must be positive",
    ),
    (
        &[("\"poll_interval_ms\": 1000", "\"poll_interval_ms\": 0")],
        "alarm_dispatch.poll_interval_ms must be in 1..2592000000",
    ),
    (
        &[(
            "\"cleanup_after_ms\": 604800000",
            "\"cleanup_after_ms\": 2592000001",
        )],
        "youtube_delivery.cleanup_after_ms must be in 1..2592000000",
    ),
    (
        &[(
            "{\"mode\": \"none\", \"milliseconds\": null}",
            "{\"mode\": \"fixed\", \"milliseconds\": 1000}",
        )],
        "alarm_dispatch max_age mode mismatch",
    ),
    (
        &[(
            "{\"mode\": \"unbounded\", \"items\": null}",
            "{\"mode\": \"bounded\", \"items\": 10}",
        )],
        "alarm_dispatch capacity mode mismatch",
    ),
    (
        &[(
            "\"wakeup_enabled\": true",
            "\"wakeup_enabled\": true, \"extra_ms\": 1",
        )],
        "decode worker settings",
    ),
];

#[test]
fn each_profile_rule_names_its_problem() {
    for (edits, want) in RULES {
        let got = mutated(edits).map(drop).expect_err(want);
        assert!(got.contains(want), "{want}: {got}");
    }
}

#[test]
fn boundaries_on_the_accepting_side_pass() {
    for edits in [
        &[("\"milliseconds\": 7200000", "\"milliseconds\": 3900000")][..],
        &[(
            "\"recovery_interval_ms\": 30000",
            "\"recovery_interval_ms\": 518339999",
        )][..],
        &[("\"milliseconds\": 30000", "\"milliseconds\": 59999")][..],
        &[(
            "\"idle_backoff_min_ms\": 250",
            "\"idle_backoff_min_ms\": 5000",
        )][..],
        &[(
            "\"enabled\": true,\n        \"configured_workers\": 1",
            "\"enabled\": false,\n        \"configured_workers\": 2",
        )][..],
    ] {
        mutated(edits).expect("boundary accepted");
    }
}

#[test]
fn problems_are_reported_together_in_sorted_order() {
    let got = mutated(&[
        ("\"max_batch\": 50", "\"max_batch\": 0"),
        (
            "\"idle_backoff_min_ms\": 250",
            "\"idle_backoff_min_ms\": 6000",
        ),
    ])
    .map(drop)
    .expect_err("two problems");
    assert!(
        got.contains("validate Hololive alarm-worker worker profile: alarm_dispatch idle backoff range is invalid; alarm_dispatch.max_batch must be positive"),
        "{got}"
    );
}

#[test]
fn production_requires_every_executor_enabled() {
    let profile = mutated(&[(
        "\"enabled\": true,\n        \"configured_workers\": 4",
        "\"enabled\": false,\n        \"configured_workers\": 4",
    )])
    .expect("disabled youtube executor is a valid profile");
    let error = render(&profile.validate_production().expect_err("production"));
    assert!(
        error.contains("alarm-worker production requires youtube_delivery executor.enabled=true"),
        "{error}"
    );
}
