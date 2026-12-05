use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::holodex::Config;
use crate::holodex::breaker::Breaker;
use crate::holodex::retryafter;

type Case = (String, Option<i64>);

#[test]
fn retry_after_accepts_go_forms_and_caps_at_five_minutes() {
    let now = UNIX_EPOCH + Duration::from_hours(497_532);
    let date = |offset: i64| {
        let at = if offset >= 0 {
            now + Duration::from_secs(offset.unsigned_abs())
        } else {
            now - Duration::from_secs(offset.unsigned_abs())
        };
        httpdate::fmt_http_date(at)
    };
    let cases: [Case; 12] = [
        ("0".to_owned(), Some(0)),
        (" 12 ".to_owned(), Some(12)),
        (date(60), Some(60)),
        (date(-60), Some(-60)),
        ("300".to_owned(), Some(300)),
        ("86400".to_owned(), Some(300)),
        (date(3600), Some(300)),
        (String::new(), None),
        ("-1".to_owned(), None),
        ("1.5".to_owned(), None),
        ("tomorrow".to_owned(), None),
        ("9999999999999999999999999999".to_owned(), None),
    ];

    for (header, delay) in cases {
        let expected: Option<SystemTime> = delay.map(|seconds| {
            if seconds >= 0 {
                now + Duration::from_secs(seconds.unsigned_abs())
            } else {
                now - Duration::from_secs(seconds.unsigned_abs())
            }
        });
        assert_eq!(retryafter::parse(&header, now), expected, "{header:?}");
    }
    assert_eq!(retryafter::parse("+12", now), None);
    assert_eq!(retryafter::parse("9223372036854775808", now), None);
}

#[tokio::test(start_paused = true)]
async fn breaker_opens_at_the_threshold_and_resets_after_the_timeout() {
    let breaker = Breaker::new(3, Duration::from_secs(30));

    assert!(!breaker.record_failure());
    breaker.record_success();
    assert!(!breaker.record_failure());
    assert!(!breaker.record_failure());
    assert!(breaker.record_failure());
    assert!(!breaker.record_failure());
    assert!(breaker.is_open());
    assert!(!breaker.allow());
    breaker.record_success();
    assert!(breaker.is_open());
    assert_eq!(breaker.retry_after(), Duration::from_secs(30));

    tokio::time::advance(Duration::from_secs(31)).await;

    assert!(!breaker.is_open());
    assert!(breaker.allow());
    assert!(!breaker.record_failure());
    assert!(!breaker.record_failure());
    assert!(breaker.record_failure());
}

#[test]
fn distributed_buckets_follow_the_request_path() {
    let config = Config::default();

    assert_eq!(config.bucket("/users/live"), "holodex:api:users:live");
    assert_eq!(config.bucket("/"), "holodex:api:root");
    assert_eq!(config.cooldown_key(), "holodex:api:cooldown");
    assert_eq!(config.circuit_key(), "holodex:api:circuit_open");
}
