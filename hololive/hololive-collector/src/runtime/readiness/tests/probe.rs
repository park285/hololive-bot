use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use hololive_shared::contracts::sourceobservation::Status;
use http::StatusCode;
use tokio::time::Instant;

use super::super::{
    Body, DISABLED_CONTENT_TYPE, PENDING_QUEUE_CAP, PROBE_CONTENT_TYPE, ReadinessState,
    bounded_count,
};
use super::{Store, Stub, probe, soon};
use crate::runtime::{HandoffState, SchedulerState};

fn golden(name: &str) -> &'static str {
    match name {
        "ready" => include_str!("../testdata/ready.json"),
        "waiting_handoff" => include_str!("../testdata/waiting_handoff.json"),
        "waiting_collection" => include_str!("../testdata/waiting_collection.json"),
        _ => include_str!("../testdata/disabled.json"),
    }
}

fn encoded(body: &Body, content_type: &'static str) -> String {
    let reply = body.reply(content_type);
    assert_eq!(reply.headers()["content-type"], content_type);
    String::from_utf8(reply.body().to_vec()).expect("utf-8")
}

#[tokio::test]
async fn readiness_bodies_match_the_go_wire_format() {
    let store = Arc::new(Store::default());
    let collecting = probe(SchedulerState::Running, Stub::default(), &store);
    let body = collecting.evaluate(soon()).await;
    assert_eq!(
        encoded(&body, PROBE_CONTENT_TYPE),
        golden("waiting_collection")
    );
    collecting.tracker.observe_success();
    collecting.tracker.add_candidates([62]);
    store.answer(vec![(62, Some(Status::Pending))]);
    let body = collecting.evaluate(soon()).await;
    assert_eq!(
        encoded(&body, PROBE_CONTENT_TYPE),
        golden("waiting_handoff")
    );
    store.answer(vec![(62, Some(Status::Processed))]);
    let body = collecting.evaluate(soon()).await;
    assert_eq!(body.http_status(), StatusCode::OK);
    assert_eq!(encoded(&body, PROBE_CONTENT_TYPE), golden("ready"));
    let disabled = Body::disabled("collector-c", 16);
    assert_eq!(disabled.http_status(), StatusCode::OK);
    assert_eq!(
        encoded(&disabled, DISABLED_CONTENT_TYPE),
        golden("disabled")
    );
}

#[tokio::test]
async fn unavailable_dependencies_are_degraded_with_their_name() {
    let store = Arc::new(Store::default());
    let failing_store = Arc::new(Store {
        pending_fails: true,
        ..Store::default()
    });
    let exited = Stub {
        exited: true,
        stall: None,
    };
    let cases = [
        (
            probe(SchedulerState::Stopping, Stub::default(), &store),
            "scheduler",
        ),
        (probe(SchedulerState::Running, exited, &store), "youtubejs"),
        (
            probe(SchedulerState::Running, Stub::default(), &failing_store),
            "postgres_queue",
        ),
    ];
    for (probe, dependency) in cases {
        let body = probe.evaluate(soon()).await;
        assert_eq!(
            (body.state, body.dependency, body.http_status()),
            (
                ReadinessState::Degraded,
                dependency,
                StatusCode::SERVICE_UNAVAILABLE
            )
        );
    }
}

#[tokio::test]
async fn a_slow_helper_fails_inside_the_total_budget() {
    let store = Arc::new(Store::default());
    let slow = Stub {
        exited: false,
        stall: Some(Duration::from_secs(10)),
    };
    let probe = probe(SchedulerState::Running, slow, &store);
    let started = Instant::now();
    let body = probe.evaluate(started + Duration::from_millis(80)).await;
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!((body.dependency, body.helper), ("youtubejs", "error"));
}

#[tokio::test]
async fn a_success_without_candidates_waits_for_handoff() {
    let store = Arc::new(Store::default());
    let probe = probe(SchedulerState::Running, Stub::default(), &store);
    probe.tracker.observe_success();
    let body = probe.evaluate(soon()).await;
    assert_eq!(
        (
            body.state,
            body.dependency,
            body.collection.handoff_candidates
        ),
        (ReadinessState::WaitingHandoff, "observation_handoff", 0)
    );
    assert_eq!(store.handoff_calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_mismatched_handoff_answer_is_degraded_and_drops_the_pending_count() {
    let store = Arc::new(Store::default());
    let probe = probe(SchedulerState::Running, Stub::default(), &store);
    probe.tracker.observe_success();
    probe.tracker.add_candidates([7]);
    store.answer(vec![(8, Some(Status::Pending))]);
    let body = probe.evaluate(soon()).await;
    assert_eq!(
        (body.state, body.dependency, body.pending.pending_queue),
        (ReadinessState::Degraded, "postgres_queue", None)
    );
}

#[tokio::test]
async fn a_completed_handoff_stays_ready_without_querying_again() {
    let store = Arc::new(Store::default());
    let probe = probe(SchedulerState::Running, Stub::default(), &store);
    probe.tracker.observe_success();
    probe.tracker.add_candidates([9]);
    store.answer(vec![(9, Some(Status::Processed))]);
    assert_eq!(probe.evaluate(soon()).await.state, ReadinessState::Ready);
    let body = probe.evaluate(soon()).await;
    assert_eq!(
        (
            body.state,
            body.collection.handoff_status,
            body.pending.pending_queue
        ),
        (ReadinessState::Ready, HandoffState::Processed, Some(3))
    );
    assert_eq!(store.handoff_calls.load(Ordering::Relaxed), 1);
}

#[test]
fn pending_counts_use_a_cap_sentinel() {
    let capped = bounded_count(PENDING_QUEUE_CAP + 1, PENDING_QUEUE_CAP).expect("capped");
    assert_eq!((capped.value, capped.capped), (PENDING_QUEUE_CAP, true));
    let exact = bounded_count(4, PENDING_QUEUE_CAP).expect("exact");
    assert_eq!((exact.value, exact.capped), (4, false));
    assert!(bounded_count(PENDING_QUEUE_CAP + 2, PENDING_QUEUE_CAP).is_err());
}
