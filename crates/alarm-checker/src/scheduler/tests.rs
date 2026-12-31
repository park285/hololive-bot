use std::assert_matches;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_alarm_core::ledger;
use hololive_shared::alarmtiming::Targets;
use time::OffsetDateTime;
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use super::{
    Checker, Parts, RELEASE_GRACE, Settings, first_aligned, lookback, next_delay, repeat, run,
};
use crate::policy::Policy;
use crate::testing::{Alarm, Database, FakeHolodex, TestKv, at, on_channel, stream, upcoming};
use crate::{Clock, DedupError, Error};

#[test]
fn the_first_run_waits_for_the_next_aligned_boundary() {
    let cases = [
        (
            "2026-05-24T10:15:00Z",
            Duration::from_mins(5),
            "2026-05-24T10:15:00Z",
        ),
        (
            "2026-05-24T10:16:30Z",
            Duration::from_mins(5),
            "2026-05-24T10:20:00Z",
        ),
        (
            "2026-05-24T10:16:30.5Z",
            Duration::from_mins(1),
            "2026-05-24T10:17:00Z",
        ),
    ];
    for (now, interval, want) in cases {
        assert_eq!(
            first_aligned(at(now), interval),
            at(want),
            "{now} {interval:?}"
        );
    }
}

#[test]
fn later_runs_wait_for_the_following_boundary() {
    assert_eq!(
        next_delay(at("2026-05-24T10:16:30Z"), Duration::from_mins(5)),
        Duration::from_secs(210)
    );
    assert_eq!(
        next_delay(at("2026-05-24T10:20:00Z"), Duration::from_mins(5)),
        Duration::from_mins(5)
    );
}

#[test]
fn the_evaluation_lookback_is_the_interval_plus_slack_with_a_minute_floor() {
    assert_eq!(
        lookback(Duration::from_secs(30)),
        time::Duration::seconds(75)
    );
    assert_eq!(
        lookback(Duration::from_mins(1)),
        time::Duration::seconds(75)
    );
    assert_eq!(
        lookback(Duration::from_mins(5)),
        time::Duration::seconds(315)
    );
}

type Ticks = Arc<Mutex<Vec<OffsetDateTime>>>;

fn record(ticks: &Ticks, clock: Clock) -> impl Future<Output = ()> + use<> {
    ticks
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(clock.now());
    tokio::time::sleep(Duration::from_secs(20))
}

async fn run_loop(clock: Clock, cancel: CancellationToken, ticks: Ticks) {
    repeat(Duration::from_mins(5), clock, &cancel, || {
        record(&ticks, clock)
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_loop_ticks_on_aligned_boundaries_until_cancelled() {
    let clock = Clock::paused(at("2026-05-24T10:16:30Z"));
    let cancel = CancellationToken::new();
    let ticks: Ticks = Arc::default();
    let task = tokio::spawn(run_loop(clock, cancel.clone(), Arc::clone(&ticks)));
    tokio::time::sleep(Duration::from_mins(11)).await;
    cancel.cancel();
    task.await.expect("loop task");
    let ticks = ticks.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(
        ticks,
        vec![at("2026-05-24T10:20:00Z"), at("2026-05-24T10:25:00Z")]
    );
}

struct Harness {
    database: Database,
    holodex: Arc<FakeHolodex>,
    kv: Arc<TestKv>,
    wake: Arc<Notify>,
    publisher: ledger::Publisher,
}

impl Harness {
    async fn new() -> Self {
        let database = Database::new().await;
        database
            .subscribe(&[
                Alarm::live("room-a", "UCchannel"),
                Alarm::live("room-b", "UCchannel"),
            ])
            .await;
        let wake = Arc::new(Notify::new());
        let publisher = ledger::Publisher::new(
            ledger::Store::new(database.pool.clone()),
            Arc::clone(&wake),
            100,
        );
        Self {
            database,
            holodex: Arc::new(FakeHolodex::default()),
            kv: Arc::new(TestKv::default()),
            wake,
            publisher,
        }
    }

    fn checker(&self, now: OffsetDateTime) -> Checker<Arc<FakeHolodex>, TestKv> {
        self.checker_every(now, Duration::from_mins(1))
    }

    fn checker_every(
        &self,
        now: OffsetDateTime,
        interval: Duration,
    ) -> Checker<Arc<FakeHolodex>, TestKv> {
        self.assemble(
            now,
            Settings {
                interval,
                release_grace: RELEASE_GRACE,
            },
        )
    }

    fn assemble(
        &self,
        now: OffsetDateTime,
        settings: Settings,
    ) -> Checker<Arc<FakeHolodex>, TestKv> {
        let parts = Parts {
            pool: self.database.pool.clone(),
            holodex: Arc::clone(&self.holodex),
            kv: Arc::clone(&self.kv),
            publisher: self.publisher.clone(),
            targets: watch::channel(Targets::default()).1,
        };
        Checker::assemble(settings, parts, Clock::paused(now))
    }

    async fn minutes(&self) -> Vec<i64> {
        self.database
            .rows(
                "SELECT (payload -> 'notification' ->> 'minutes_until')::bigint FROM alarm_dispatch_events ORDER BY id",
                &[],
            )
            .await
            .iter()
            .map(|row| row.get(0))
            .collect()
    }

    async fn deliveries(&self) -> Vec<(String, String)> {
        self.database
            .rows(
                "SELECT d.room_id::text, e.stream_id FROM alarm_dispatch_deliveries d JOIN alarm_dispatch_events e ON e.id = d.event_id ORDER BY d.room_id",
                &[],
            )
            .await
            .iter()
            .map(|row| (row.get(0), row.get(1)))
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crossed_upcoming_bucket_is_published_once_per_room_and_wakes_the_runner() {
    let harness = Harness::new().await;
    let now = at("2026-05-24T10:00:00Z");
    harness
        .holodex
        .set(vec![upcoming("v1", at("2026-05-24T10:05:30Z"))]);
    let mut checker = harness.checker(now);
    let policy = Policy::default();
    checker.iteration(&policy).await.expect("first iteration");
    let expected = vec![
        ("room-a".to_owned(), "v1".to_owned()),
        ("room-b".to_owned(), "v1".to_owned()),
    ];
    assert_eq!(harness.deliveries().await, expected);
    assert!(
        tokio::time::timeout(Duration::ZERO, harness.wake.notified())
            .await
            .is_ok()
    );
    assert_eq!(harness.holodex.calls(), vec![vec!["UCchannel".to_owned()]]);
    checker.clock = Clock::paused(at("2026-05-24T10:01:00Z"));
    checker.iteration(&policy).await.expect("second iteration");
    assert_eq!(harness.deliveries().await, expected);
    let mut families = hololive_shared::metrics::Families::default();
    checker.export(&mut families);
    harness.publisher.export(&mut families);
    let rendered = String::from_utf8(families.render()).expect("utf-8 exposition");
    assert!(
        rendered.contains("alarm_dispatch_publish_inserted_deliveries_total 2"),
        "{rendered}"
    );
    assert!(
        rendered.contains("alarm_dispatch_wakeup_sent_total 1"),
        "{rendered}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_holodex_failure_without_persisted_sessions_fails_the_iteration() {
    let harness = Harness::new().await;
    harness.holodex.fail(true);
    let checker = harness.checker(at("2026-05-24T10:00:00Z"));
    let outcome = checker.iteration(&Policy::default()).await;
    assert_matches!(outcome, Err(Error::Holodex(_)), "{outcome:?}");
    assert_eq!(harness.deliveries().await, Vec::new());
}

fn both_rooms(stream: &str) -> Vec<(String, String)> {
    vec![
        ("room-a".to_owned(), stream.to_owned()),
        ("room-b".to_owned(), stream.to_owned()),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failing_channel_stays_due_without_silencing_another_channels_catchup() {
    let harness = Harness::new().await;
    harness
        .database
        .subscribe(&[Alarm::live("room-c", "UCother")])
        .await;
    let now = at("2026-05-24T10:02:00Z");
    let unreadable = on_channel("UCother", upcoming("far", at("2026-05-24T15:00:00Z")));
    harness.kv.corrupt_schedule("room-c", &unreadable).await;
    let started = stream("started", "live", at("2026-05-24T10:01:00Z"));
    harness.holodex.set(vec![started, unreadable]);
    let mut checker = harness.checker(now);
    let policy = Policy::default();
    for seconds in [0, 30] {
        checker.clock = Clock::paused(now + time::Duration::seconds(seconds));
        let outcome = checker.iteration(&policy).await;
        assert_matches!(
            outcome,
            Err(Error::Dedup(DedupError::Decode { .. })),
            "{outcome:?}"
        );
        assert_eq!(harness.deliveries().await, both_rooms("started"));
    }
    assert_eq!(
        harness.holodex.calls(),
        [
            vec!["UCchannel".to_owned(), "UCother".to_owned()],
            vec!["UCother".to_owned()],
        ]
    );
}

async fn tick(
    checker: &mut Checker<Arc<FakeHolodex>, TestKv>,
    policy: &Policy,
    from: OffsetDateTime,
    minutes: RangeInclusive<i64>,
) {
    for minute in minutes {
        checker.clock = Clock::paused(from + time::Duration::minutes(minute));
        checker.iteration(policy).await.expect("iteration");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_hour_ahead_alert_between_sparse_checks_is_sent_on_time() {
    let harness = Harness::new().await;
    harness
        .holodex
        .set(vec![upcoming("v1", at("2026-05-24T11:01:30Z"))]);
    let policy = Policy::new(&[60, 3, 1]);
    let from = at("2026-05-24T10:00:00Z");
    let mut checker = harness.checker(from);
    tick(&mut checker, &policy, from, 0..=2).await;
    assert_eq!(harness.deliveries().await, both_rooms("v1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_on_a_minute_boundary_is_sent_at_that_tick() {
    let harness = Harness::new().await;
    harness
        .holodex
        .set(vec![upcoming("v1", at("2026-05-24T11:00:00Z"))]);
    let policy = Policy::new(&[60, 3, 1]);
    let from = at("2026-05-24T09:58:00Z");
    let mut checker = harness.checker(from);
    tick(&mut checker, &policy, from, 0..=2).await;
    assert_eq!(harness.deliveries().await, both_rooms("v1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_for_a_later_stream_is_not_hidden_by_the_nearest_one() {
    let harness = Harness::new().await;
    harness.holodex.set(vec![
        upcoming("near", at("2026-05-24T12:00:00Z")),
        upcoming("far", at("2026-05-25T10:01:30Z")),
    ]);
    let policy = Policy::new(&[1440, 3, 1]);
    let from = at("2026-05-24T10:00:00Z");
    let mut checker = harness.checker(from);
    tick(&mut checker, &policy, from, 0..=2).await;
    assert_eq!(harness.deliveries().await, both_rooms("far"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_announced_between_sparse_checks_still_gets_its_crossed_alert() {
    let harness = Harness::new().await;
    let early = upcoming("early", at("2026-05-24T15:00:00Z"));
    harness.holodex.set(vec![early.clone()]);
    let policy = Policy::new(&[60, 3, 1]);
    let from = at("2026-05-24T10:00:00Z");
    let mut checker = harness.checker(from);
    tick(&mut checker, &policy, from, 0..=1).await;
    harness.holodex.set(vec![
        early,
        upcoming("announced", at("2026-05-24T11:03:00Z")),
    ]);
    tick(&mut checker, &policy, from, 2..=5).await;
    assert_eq!(harness.deliveries().await, both_rooms("announced"));
    assert_eq!(harness.minutes().await, [60]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crossing_found_late_reports_the_minutes_that_remain() {
    let harness = Harness::new().await;
    let early = upcoming("early", at("2026-05-24T15:00:00Z"));
    harness.holodex.set(vec![early.clone()]);
    let policy = Policy::default();
    let from = at("2026-05-24T10:00:00Z");
    let mut checker = harness.checker(from);
    tick(&mut checker, &policy, from, 0..=1).await;
    harness
        .holodex
        .set(vec![early, upcoming("soon", at("2026-05-24T10:06:30Z"))]);
    tick(&mut checker, &policy, from, 2..=5).await;
    assert_eq!(harness.deliveries().await, both_rooms("soon"));
    assert_eq!(harness.minutes().await, [1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_loop_has_released_the_claims_of_its_cancelled_dispatch() {
    let harness = Harness::new().await;
    harness
        .holodex
        .set(vec![upcoming("v1", at("2026-05-24T10:05:30Z"))]);
    let checker = harness.checker_every(at("2026-05-24T10:00:00Z"), Duration::from_millis(50));
    let reply = harness.kv.delay_claim_reply(1);
    harness.kv.delay_delete(Duration::from_millis(300));
    let cancel = CancellationToken::new();
    let claims = || {
        harness
            .kv
            .acquired()
            .into_iter()
            .map(|key| {
                let value = harness.kv.value(&key);
                (key, value)
            })
            .collect::<Vec<_>>()
    };
    let stop = async {
        while harness.kv.acquired().len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
        while claims().iter().all(|(_, value)| value.is_some()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        reply.notify_one();
    };
    let stopped = async {
        Box::pin(run(&checker, cancel.clone())).await;
        claims()
    };
    let left = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(stopped, stop).0
    })
    .await;
    let released: Vec<(String, Option<String>)> = harness
        .kv
        .acquired()
        .into_iter()
        .map(|key| (key, None))
        .collect();
    assert_eq!(
        left.ok(),
        Some(released),
        "the loop must stop only after both claims are released"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_loop_does_not_wait_for_a_stalled_release() {
    let harness = Harness::new().await;
    harness
        .holodex
        .set(vec![upcoming("v1", at("2026-05-24T10:05:30Z"))]);
    let checker = harness.assemble(
        at("2026-05-24T10:00:00Z"),
        Settings {
            interval: Duration::from_millis(50),
            release_grace: Duration::from_millis(50),
        },
    );
    let _reply = harness.kv.delay_claim_reply(1);
    harness.kv.delay_delete(Duration::from_hours(1));
    let cancel = CancellationToken::new();
    let stop = async {
        while harness.kv.acquired().len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    let stopped = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(Box::pin(run(&checker, cancel.clone())), stop);
    })
    .await;
    assert_eq!(
        stopped.ok(),
        Some(()),
        "the loop must stop without the stalled release"
    );
    assert!(
        harness
            .kv
            .acquired()
            .iter()
            .any(|key| harness.kv.value(key).is_some()),
        "the stalled release leaves its claim for the next start to reclaim"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restarted_loop_sends_the_alarm_a_dead_dispatch_claimed_without_publishing() {
    let harness = Harness::new().await;
    let now = at("2026-05-24T10:00:00Z");
    harness
        .holodex
        .set(vec![upcoming("v1", at("2026-05-24T10:05:30Z"))]);
    let policy = Policy::default();
    let dead = harness.checker(now);
    let _reply = harness.kv.delay_claim_reply(1);
    let mut killed = std::mem::ManuallyDrop::new(Box::pin(dead.iteration(&policy)));
    let outcome = tokio::time::timeout(Duration::from_millis(500), &mut *killed).await;
    assert!(
        outcome.is_err(),
        "the dispatch must die while it holds claims: {outcome:?}"
    );
    let orphaned = harness.kv.acquired();
    assert!(orphaned.len() >= 2, "{orphaned:?}");
    for key in &orphaned {
        assert!(harness.kv.value(key).is_some(), "{key}");
    }
    assert_eq!(harness.deliveries().await, Vec::new());

    let restarted = harness.checker_every(now, Duration::from_millis(50));
    let cancel = CancellationToken::new();
    let stop = async {
        while harness.deliveries().await.len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    let ran = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(Box::pin(run(&restarted, cancel.clone())), stop);
    })
    .await;
    assert_eq!(
        ran.ok(),
        Some(()),
        "the restarted loop must publish the alarm its predecessor left claimed"
    );
    assert_eq!(harness.deliveries().await, both_rooms("v1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restarted_loop_sends_the_live_alarm_a_dead_dispatch_claimed_without_publishing() {
    let harness = Harness::new().await;
    let now = at("2026-05-24T10:02:00Z");
    harness
        .holodex
        .set(vec![stream("started", "live", at("2026-05-24T10:01:00Z"))]);
    let policy = Policy::default();
    let dead = harness.checker(now);
    let _reply = harness.kv.delay_claim_reply(1);
    let mut killed = std::mem::ManuallyDrop::new(Box::pin(dead.iteration(&policy)));
    let outcome = tokio::time::timeout(Duration::from_millis(500), &mut *killed).await;
    assert!(
        outcome.is_err(),
        "the dispatch must die while it holds claims: {outcome:?}"
    );
    let orphaned = harness.kv.acquired();
    assert!(orphaned.len() >= 2, "{orphaned:?}");
    assert_eq!(harness.deliveries().await, Vec::new());

    let restarted = harness.checker(now);
    let outcome = restarted.iteration(&policy).await;
    assert_matches!(outcome, Ok(()), "{outcome:?}");
    assert_eq!(harness.deliveries().await, both_rooms("started"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claims_taken_after_the_first_clean_check_are_left_to_their_holder() {
    let harness = Harness::new().await;
    let now = at("2026-05-24T10:00:00Z");
    let policy = Policy::default();
    let settled = harness.checker(now);
    let outcome = settled.iteration(&policy).await;
    assert_matches!(outcome, Ok(()), "{outcome:?}");

    harness
        .holodex
        .set(vec![upcoming("v1", at("2026-05-24T10:05:30Z"))]);
    let other = harness.checker(now);
    let _reply = harness.kv.delay_claim_reply(1);
    let mut in_flight = std::mem::ManuallyDrop::new(Box::pin(other.iteration(&policy)));
    let outcome = tokio::time::timeout(Duration::from_millis(500), &mut *in_flight).await;
    assert!(
        outcome.is_err(),
        "the other dispatch must still hold its claims: {outcome:?}"
    );
    let claimed = harness.kv.acquired();
    assert!(claimed.len() >= 2, "{claimed:?}");

    let outcome = settled.iteration(&policy).await;
    assert_matches!(outcome, Ok(()), "{outcome:?}");
    assert_eq!(harness.deliveries().await, Vec::new());
    for key in &claimed {
        assert!(harness.kv.value(key).is_some(), "{key}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recovery_pass_that_could_not_read_the_claims_is_repeated() {
    let harness = Harness::new().await;
    let now = at("2026-05-24T10:00:00Z");
    harness
        .holodex
        .set(vec![upcoming("v1", at("2026-05-24T10:05:30Z"))]);
    let policy = Policy::default();
    let dead = harness.checker(now);
    let _reply = harness.kv.delay_claim_reply(1);
    let mut killed = std::mem::ManuallyDrop::new(Box::pin(dead.iteration(&policy)));
    let outcome = tokio::time::timeout(Duration::from_millis(500), &mut *killed).await;
    assert!(
        outcome.is_err(),
        "the dispatch must die while it holds claims: {outcome:?}"
    );
    assert_eq!(harness.deliveries().await, Vec::new());

    let restarted = harness.checker(now);
    harness.kv.fail(true);
    let outcome = restarted.iteration(&policy).await;
    assert!(outcome.is_err(), "{outcome:?}");
    assert_eq!(harness.deliveries().await, Vec::new());

    harness.kv.fail(false);
    let outcome = restarted.iteration(&policy).await;
    assert_matches!(outcome, Ok(()), "{outcome:?}");
    assert_eq!(harness.deliveries().await, both_rooms("v1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_live_alarm_missed_by_a_failed_first_check_is_recovered_by_the_next() {
    let harness = Harness::new().await;
    let now = at("2026-05-24T10:02:00Z");
    harness
        .holodex
        .set(vec![stream("started", "live", at("2026-05-24T10:01:00Z"))]);
    let policy = Policy::default();
    let dead = harness.checker(now);
    let _reply = harness.kv.delay_claim_reply(1);
    let mut killed = std::mem::ManuallyDrop::new(Box::pin(dead.iteration(&policy)));
    let outcome = tokio::time::timeout(Duration::from_millis(500), &mut *killed).await;
    assert!(
        outcome.is_err(),
        "the dispatch must die while it holds claims: {outcome:?}"
    );

    let restarted = harness.checker(now);
    harness.holodex.fail(true);
    let outcome = restarted.iteration(&policy).await;
    assert!(outcome.is_err(), "{outcome:?}");
    assert_eq!(harness.deliveries().await, Vec::new());

    harness.holodex.fail(false);
    let outcome = restarted.iteration(&policy).await;
    assert_matches!(outcome, Ok(()), "{outcome:?}");
    assert_eq!(harness.deliveries().await, both_rooms("started"));
}
