mod lease;
mod run;
pub mod support;
mod targets;

use std::time::Duration;

use hololive_shared::contracts::sourceobservation::LeaseProof;

use super::{Config, JobSpec, release_jitter};
use crate::collection::JobKind;

pub fn test_config() -> Config {
    Config {
        lease_ttl: Duration::from_secs(90),
        renew_interval: Duration::from_secs(20),
        renew_timeout: Duration::from_secs(5),
        db_timeout: Duration::from_secs(5),
        cleanup_timeout: Duration::from_secs(5),
        min_release_jitter: Duration::from_millis(100),
        max_release_jitter: Duration::from_millis(200),
        acquisition_batch: 10,
        queue_capacity: 4,
    }
}

#[test]
fn job_specs_validate_subject_interval_and_build_deterministic_keys() {
    let spec = JobSpec::new(JobKind::CommunityCollect, "UC_A", Duration::from_secs(60))
        .expect("subject spec");
    assert_eq!(spec.key(), "collector:youtubejs:community_collect:UC_A");

    let global = JobSpec::new(
        JobKind::HolodexLive,
        "global:holodex_live",
        Duration::from_secs(30),
    )
    .expect("global spec");
    assert_eq!(global.key(), "collector:holodex:holodex_live:global");

    let long_subject = "a".repeat(257);
    for (kind, subject, interval) in [
        (JobKind::CommunityCollect, "", Duration::from_secs(60)),
        (JobKind::CommunityCollect, " UC_A", Duration::from_secs(60)),
        (
            JobKind::CommunityCollect,
            long_subject.as_str(),
            Duration::from_secs(60),
        ),
        (JobKind::CommunityCollect, "UC_A", Duration::ZERO),
        (JobKind::HolodexLive, "UC_A", Duration::from_secs(60)),
    ] {
        assert!(
            JobSpec::new(kind, subject, interval).is_err(),
            "{kind} {subject:?} {interval:?}"
        );
    }
}

#[test]
fn release_jitter_is_deterministic_and_respects_bounds() {
    let proof = |key: &str, epoch: i64| LeaseProof {
        job_key: key.to_owned(),
        fence_epoch: epoch,
        ..LeaseProof::default()
    };
    let min = Duration::from_millis(100);
    let max = Duration::from_millis(500);

    let first = release_jitter(&proof("job-a", 1), min, max);
    let repeat = release_jitter(&proof("job-a", 1), min, max);
    assert_eq!(first, repeat);
    assert!((min..=max).contains(&first));

    assert_eq!(release_jitter(&proof("job-a", 1), min, min), min);
    assert_eq!(
        release_jitter(&proof("job-a", 1), Duration::ZERO, Duration::ZERO),
        Duration::ZERO
    );
    assert_eq!(release_jitter(&proof("job-a", 1), max, min), max);

    let samples: Vec<Duration> = (1..=8)
        .map(|epoch| release_jitter(&proof("job-a", epoch), min, max))
        .collect();
    assert!(samples.iter().all(|delay| (min..=max).contains(delay)));
    assert!(samples.windows(2).any(|pair| pair[0] != pair[1]));
}

type ConfigMutation = (&'static str, fn(&mut Config));

#[test]
fn config_validation_rejects_invalid_timeouts_jitter_and_capacities() {
    assert!(test_config().validate().is_ok());

    let mutations: [ConfigMutation; 8] = [
        ("zero lease_ttl", |c| c.lease_ttl = Duration::ZERO),
        ("renew >= lease_ttl", |c| c.renew_interval = c.lease_ttl),
        ("zero renew_timeout", |c| c.renew_timeout = Duration::ZERO),
        ("zero db_timeout", |c| c.db_timeout = Duration::ZERO),
        ("zero cleanup_timeout", |c| {
            c.cleanup_timeout = Duration::ZERO;
        }),
        ("min > max jitter", |c| {
            c.min_release_jitter = Duration::from_secs(2);
            c.max_release_jitter = Duration::from_secs(1);
        }),
        ("zero acquisition_batch", |c| c.acquisition_batch = 0),
        ("zero queue_capacity", |c| c.queue_capacity = 0),
    ];
    for (label, mutate) in mutations {
        let mut config = test_config();
        mutate(&mut config);
        assert!(config.validate().is_err(), "{label}");
    }
}
