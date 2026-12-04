use std::time::Duration;

use super::{Component, Health, round_to_second};

#[test]
fn responses_follow_the_go_health_shape() {
    let health = Health::new("");
    assert_eq!(health.version(), "dev");
    let response = health.response();
    assert_eq!(response.status, "ok");
    assert_eq!(
        String::from_utf8(jsonv::must_marshal(&response.to_json())).expect("utf-8"),
        "{\"status\":\"ok\",\"version\":\"dev\",\"uptime\":\"0s\",\"goroutines\":0}"
    );
}

#[test]
fn readiness_turns_not_ready_when_any_component_is_not_ready() {
    let health = Health::new("v1.2.3");
    health.set_component(
        "youtube",
        Component {
            ready: true,
            degraded: false,
        },
    );
    assert!(health.readiness().1);
    health.set_component(
        "alpha",
        Component {
            ready: false,
            degraded: true,
        },
    );
    let (response, ready) = health.readiness();
    assert!(!ready);
    assert_eq!(response.status, "not_ready");
    assert_eq!(
        String::from_utf8(jsonv::must_marshal(&response.to_json())).expect("utf-8"),
        "{\"status\":\"not_ready\",\"version\":\"v1.2.3\",\"uptime\":\"0s\",\"goroutines\":0,\"components\":{\"alpha\":{\"ready\":false,\"degraded\":true},\"youtube\":{\"ready\":true,\"degraded\":false}}}"
    );
    health.remove_component("alpha");
    assert!(health.readiness().1);
}

#[test]
fn uptime_rounds_half_seconds_up_like_go() {
    assert_eq!(round_to_second(Duration::from_millis(499)), "0s");
    assert_eq!(round_to_second(Duration::from_millis(500)), "1s");
    assert_eq!(round_to_second(Duration::from_millis(61_499)), "1m1s");
    assert_eq!(round_to_second(Duration::from_secs(3_600)), "1h0m0s");
}

#[tokio::test]
async fn goroutines_report_live_runtime_tasks() {
    let health = Health::new("v");
    let task = tokio::spawn(std::future::pending::<()>());
    assert!(health.response().goroutines >= 1);
    task.abort();
}
