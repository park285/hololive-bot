use std::time::Duration;

use iris_client::ReplyStatusSnapshot;

use super::{Check, Code, Decision, Lookup, decide, next_step};
use crate::iris::testiris::{Script, serve};

const HORIZON: Duration = Duration::from_mins(30);

fn snapshot(request_id: &str, state: &str, reason: Option<&str>) -> ReplyStatusSnapshot {
    let mut snapshot = ReplyStatusSnapshot::default();
    snapshot.request_id = request_id.to_owned();
    snapshot.state = state.into();
    snapshot.reason = reason.map(str::to_owned);
    snapshot
}

fn decide_snapshot(
    status: &ReplyStatusSnapshot,
    elapsed: Duration,
    generation: u32,
    budget: bool,
) -> Decision {
    decide(&Check {
        request_id: "req-1",
        status: Lookup::Found(status),
        elapsed,
        horizon: HORIZON,
        generation,
        retry_budget_left: budget,
    })
}

fn quarantine(code: Code, detail: &str) -> Decision {
    Decision::Quarantine {
        code,
        detail: detail.to_owned(),
    }
}

#[test]
fn check_steps_widen_from_fifteen_seconds_to_five_minutes() {
    for (elapsed, step) in [
        (0, 15),
        (19, 15),
        (20, 60),
        (79, 60),
        (80, 300),
        (3600, 300),
    ] {
        assert_eq!(
            next_step(Duration::from_secs(elapsed)),
            Duration::from_secs(step),
            "{elapsed}s"
        );
    }
}

#[test]
fn stored_codes_keep_their_ledger_values() {
    let codes = [
        (Code::Failed, "handoff_failed"),
        (Code::OutcomeUnknown, "handoff_outcome_unknown"),
        (Code::StatusMissing, "handoff_status_missing"),
        (Code::Unconfirmed, "handoff_unconfirmed"),
        (Code::RoomNotJoined, "handoff_room_not_joined"),
    ];
    for (code, stored) in codes {
        assert_eq!(code.as_str(), stored);
    }
}

#[test]
fn snapshots_decide_the_next_ledger_transition() {
    let cases = [
        ("handoff_completed", None, 0, true, Decision::Complete),
        (
            "failed",
            Some("room_not_joined"),
            0,
            true,
            Decision::RoomNotJoined,
        ),
        (
            "failed",
            Some("future_failure"),
            0,
            true,
            quarantine(
                Code::OutcomeUnknown,
                "iris reply failure reason is not recognized",
            ),
        ),
        ("failed", None, 0, true, Decision::Reissue),
        ("failed", None, 1, true, Decision::Reissue),
        ("failed", None, 2, true, Decision::Exhausted),
        ("failed", None, 0, false, Decision::Exhausted),
        ("sending", None, 0, true, Decision::Reschedule),
    ];
    for (state, reason, generation, budget, expected) in cases {
        let status = snapshot("req-1", state, reason);
        let decision = decide_snapshot(&status, Duration::from_secs(10), generation, budget);
        assert_eq!(decision, expected, "{status:?} generation {generation}");
    }
}

#[test]
fn unexpected_snapshots_are_quarantined_as_outcome_unknown() {
    let cases = [
        (
            "req-1",
            "outcome_unknown",
            "iris reply status outcome_unknown",
        ),
        ("req-1", "delivered", "iris reply status is not recognized"),
        (
            "req-2",
            "handoff_completed",
            "iris reply status request id does not match",
        ),
    ];
    for (request_id, state, detail) in cases {
        let status = snapshot(request_id, state, None);
        assert_eq!(
            decide_snapshot(&status, Duration::from_secs(10), 0, true),
            quarantine(Code::OutcomeUnknown, detail),
            "{status:?}"
        );
    }
}

#[test]
fn pending_at_the_horizon_is_quarantined_as_unconfirmed() {
    assert_eq!(
        decide_snapshot(&snapshot("req-1", "queued", None), HORIZON, 0, true),
        quarantine(
            Code::Unconfirmed,
            "iris handoff unconfirmed at horizon: iris reply status queued"
        )
    );
}

fn unconfirmed(last: &str) -> Decision {
    quarantine(
        Code::Unconfirmed,
        &format!("iris handoff unconfirmed at horizon: {last}"),
    )
}

fn query_cases() -> [(Script, Duration, Decision); 5] {
    let busy = Script::Json(503, r#"{"message":"busy"}"#);
    [
        (
            Script::Json(404, r#"{"message":"missing"}"#),
            Duration::ZERO,
            quarantine(Code::StatusMissing, "iris reply status not found"),
        ),
        (
            Script::Json(200, r#"{"requestId":"req-2","state":"handoff_completed"}"#),
            Duration::ZERO,
            quarantine(
                Code::OutcomeUnknown,
                "iris reply status request id does not match",
            ),
        ),
        (busy, Duration::ZERO, Decision::Reschedule),
        (
            busy,
            HORIZON,
            unconfirmed("iris reply status query failed with http 503"),
        ),
        (
            Script::Abort,
            HORIZON,
            unconfirmed("iris reply status query failed"),
        ),
    ]
}

#[test]
fn timed_out_queries_wait_until_the_horizon() {
    let check = |elapsed| Check {
        request_id: "req-1",
        status: Lookup::TimedOut,
        elapsed,
        horizon: HORIZON,
        generation: 0,
        retry_budget_left: true,
    };
    assert_eq!(decide(&check(Duration::ZERO)), Decision::Reschedule);
    assert_eq!(
        decide(&check(HORIZON)),
        unconfirmed("iris reply status query failed")
    );
}

#[tokio::test]
async fn status_query_failures_decide_from_the_iris_error() {
    for (script, elapsed, expected) in query_cases() {
        let client = serve(script).await;
        let status = client.get_reply_status("req-1").await;
        let error = status.as_ref().expect_err("scripted query failure");
        let decision = decide(&Check {
            request_id: "req-1",
            status: Lookup::Failed(error),
            elapsed,
            horizon: HORIZON,
            generation: 0,
            retry_budget_left: true,
        });
        assert_eq!(decision, expected, "{script:?}: {error}");
    }
}
