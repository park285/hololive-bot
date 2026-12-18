use std::time::Duration;

use hololive_collector_core::collection::JobKind;

use crate::runtime::{ExecutionProfile, ProfileError, ProfileInput};

const fn input(max_calls: usize, inflight: usize) -> ProfileInput {
    ProfileInput {
        max_calls,
        request_timeout: Duration::from_secs(30),
        rate_interval: Duration::from_secs(1),
        inflight,
        overhead: Duration::from_secs(5),
    }
}

#[test]
fn collect_timeout_covers_requests_limiter_reservations_and_overhead() {
    let profile = ExecutionProfile::new(input(4, 3)).expect("profile");
    assert_eq!(
        profile.collect_timeout(),
        Duration::from_secs(4 * 30 + 4 * 3 + 5)
    );
    let unlimited = ProfileInput {
        rate_interval: Duration::ZERO,
        ..input(1, 2)
    };
    assert_eq!(
        ExecutionProfile::new(unlimited)
            .expect("profile")
            .collect_timeout(),
        Duration::from_secs(35)
    );
}

#[test]
fn profiles_reject_empty_budgets_and_overflow() {
    let cases = [
        (input(0, 1), ProfileError::OutsideBounds),
        (input(1, 0), ProfileError::OutsideBounds),
        (
            ProfileInput {
                request_timeout: Duration::ZERO,
                ..input(1, 1)
            },
            ProfileError::OutsideBounds,
        ),
        (
            ProfileInput {
                overhead: Duration::ZERO,
                ..input(1, 1)
            },
            ProfileError::OutsideBounds,
        ),
        (input(usize::MAX, 2), ProfileError::Overflow),
        (
            ProfileInput {
                request_timeout: Duration::MAX,
                ..input(2, 1)
            },
            ProfileError::Overflow,
        ),
    ];
    for (input, want) in cases {
        assert_eq!(ExecutionProfile::new(input), Err(want), "{input:?}");
    }
}

#[test]
fn upstream_call_budgets_follow_the_job_kind() {
    let config = crate::config::tests::fixture_config();
    let calls = |job| {
        crate::runtime::profile_input(job, &config, Duration::from_secs(7), Duration::from_secs(9))
    };
    assert_eq!(calls(JobKind::YoutubejsContent).max_calls, 4);
    assert_eq!(calls(JobKind::YoutubejsChannelLive).max_calls, 33);
    let holodex = calls(JobKind::HolodexLive);
    assert_eq!(
        (
            holodex.max_calls,
            holodex.request_timeout,
            holodex.rate_interval
        ),
        (1, Duration::from_secs(7), Duration::ZERO)
    );
    let official = calls(JobKind::OfficialSchedule);
    assert_eq!(official.request_timeout, Duration::from_secs(9));
    let community = calls(JobKind::CommunityCollect);
    assert_eq!(
        (community.request_timeout, community.rate_interval),
        (
            config.limits.youtubejs_request_timeout,
            config.limits.request_interval
        )
    );
}
