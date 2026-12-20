use std::time::{Duration, SystemTime};

use hololive_alarm_core::ledger::{Claim, Claimed, Disposition, Leased, Unit};
use hololive_alarm_core::payload::{Event, Stream};
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use workercontract::AttemptOutcome;

use super::super::cause::Cause;
use super::super::group::group;
use super::super::idle::{Idle, Woken};
use super::super::metrics::Metrics;
use super::super::plan::{Plan, retry_after};
use super::support::{delivery, policy};

type Shape<'a> = (i64, Option<&'a str>, Vec<i64>);

fn leased(id: i64, unit: i64, attempt: i32, event: Event) -> Leased {
    Leased {
        delivery: Claimed {
            claim: Claim { id, attempt },
            event_id: id,
            room_id: "room-a".to_owned(),
            dedupe_key: format!("dedupe-{id}"),
            claim_keys: vec![format!("notified:claim:{id}")],
            group_key: format!("group-{unit}"),
            unit: Unit {
                id: unit,
                client_request_id: format!("hololive-alarm:{unit:08}"),
            },
            unpinned: true,
            next_attempt_at: SystemTime::UNIX_EPOCH,
            lock_expires_at: None,
            last_error: String::new(),
            last_error_code: String::new(),
            created_at: SystemTime::UNIX_EPOCH,
        },
        event,
        context: delivery("unused", &[]).context,
    }
}

fn broadcast(video: &str) -> Event {
    let mut event = delivery(video, &[]).event;
    if let Event::Broadcast(broadcast) = &mut event
        && video.is_empty()
    {
        broadcast.stream = Some(Stream::default());
    }
    event
}

#[tokio::test(start_paused = true)]
async fn wakeup_waits_back_off_until_a_signal_resets_them() {
    let mut idle = Idle::new(&policy());
    let notify = Notify::new();
    let token = CancellationToken::new();
    let metrics = Metrics::default();
    let mut waited = Vec::new();
    for _ in 0..5 {
        let started = Instant::now();
        assert_eq!(idle.wait(&notify, &token, &metrics).await, Woken::TimedOut);
        waited.push(started.elapsed());
    }
    let millis = |ms| Duration::from_millis(ms);
    assert_eq!(
        waited,
        [
            millis(100),
            millis(200),
            millis(400),
            millis(800),
            millis(1000)
        ]
    );
    notify.notify_one();
    let started = Instant::now();
    assert_eq!(idle.wait(&notify, &token, &metrics).await, Woken::Consumed);
    assert_eq!(started.elapsed(), Duration::ZERO);
    let started = Instant::now();
    assert_eq!(idle.wait(&notify, &token, &metrics).await, Woken::TimedOut);
    assert_eq!(started.elapsed(), millis(100));
    assert_eq!(
        (metrics.wakeup_consumed.get(), metrics.wakeup_timeout.get()),
        (1, 6)
    );
}

#[tokio::test(start_paused = true)]
async fn polling_without_wakeups_sleeps_the_poll_interval() {
    let mut config = policy();
    config.wakeup_enabled = false;
    let mut idle = Idle::new(&config);
    let notify = Notify::new();
    notify.notify_one();
    let token = CancellationToken::new();
    let metrics = Metrics::default();
    let started = Instant::now();
    assert_eq!(idle.wait(&notify, &token, &metrics).await, Woken::TimedOut);
    assert_eq!(started.elapsed(), Duration::from_secs(1));
    assert_eq!(metrics.wakeup_consumed.get(), 0);
}

#[tokio::test(start_paused = true)]
async fn shutdown_ends_an_idle_wait() {
    let mut idle = Idle::new(&policy());
    let token = CancellationToken::new();
    token.cancel();
    let metrics = Metrics::default();
    assert_eq!(
        idle.wait(&Notify::new(), &token, &metrics).await,
        Woken::Cancelled
    );
}

#[test]
fn retry_delays_grow_by_attempt_and_clamp_long_hints() {
    let secs = Duration::from_secs;
    let cases = [
        (1, None, (secs(5), false)),
        (2, None, (secs(10), false)),
        (1, Some(secs(30)), (secs(30), false)),
        (6, Some(secs(20)), (secs(30), false)),
        (1, Some(secs(3600)), (Duration::from_mins(5), true)),
    ];
    for (attempt, hint, want) in cases {
        assert_eq!(retry_after(attempt, hint), want, "{attempt} {hint:?}");
    }
}

#[test]
fn retryable_post_send_causes_get_the_longer_attempt_budget() {
    let members = [leased(1, 1, 4, broadcast("vecPlan0001"))];
    let timeout = Plan::new(&members, &Cause::Timeout);
    assert_eq!(
        timeout.rows[0].failure.disposition,
        Disposition::Retry(Duration::from_secs(25))
    );
    let members = [leased(1, 1, 2, broadcast("vecPlan0001"))];
    let invalid = Plan::new(&members, &Cause::Invalid("broken"));
    assert_eq!(invalid.rows[0].failure.disposition, Disposition::Dlq);
    assert_eq!(invalid.rows[0].failure.error.code(), "unknown");
    assert!(invalid.terminal());
    assert_eq!(
        invalid.requeued()[0].disposition,
        Disposition::Retry(Duration::from_secs(15))
    );
}

#[test]
fn shutdown_and_timeout_causes_keep_their_go_codes_and_routes() {
    let cases = [
        (Cause::Timeout, "timeout", true, AttemptOutcome::Timeout),
        (Cause::Canceled, "canceled", false, AttemptOutcome::Canceled),
        (
            Cause::RoomMismatch,
            "unknown",
            false,
            AttemptOutcome::Failed,
        ),
    ];
    for (cause, code, retryable, attempt) in cases {
        assert_eq!(cause.code(), code, "{cause}");
        assert_eq!(cause.ambiguous_retryable(), retryable, "{cause}");
        assert_eq!(cause.attempt(), attempt, "{cause}");
    }
}

#[test]
fn deliveries_group_by_send_unit_and_split_invalid_members() {
    let groups = group(vec![
        leased(1, 10, 0, broadcast("vecGroup001")),
        leased(2, 20, 0, broadcast("vecGroup002")),
        leased(3, 10, 0, broadcast("")),
        leased(4, 10, 0, broadcast("vecGroup004")),
    ]);
    let shape: Vec<Shape<'_>> = groups
        .iter()
        .map(|group| {
            let ids = group.members.iter().map(|m| m.delivery.claim.id).collect();
            (group.unit.id, group.invalid, ids)
        })
        .collect();
    assert_eq!(
        shape,
        [
            (10, None, vec![1, 4]),
            (20, None, vec![2]),
            (
                10,
                Some("alarm notification has no YouTube target"),
                vec![3]
            ),
        ]
    );
}
