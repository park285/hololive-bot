use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use time::OffsetDateTime;
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use super::{Checker, Parts, Settings, first_aligned, lookback, next_delay, repeat};
use crate::checker::policy::Policy;
use crate::checker::testing::{Alarm, Database, FakeHolodex, TestKv, at, upcoming};
use crate::checker::{Clock, Error};
use crate::ledger;
use hololive_shared::alarmtiming::Targets;

#[test]
fn the_first_run_waits_for_the_next_aligned_boundary_like_go() {
    let cases = [
        (
            "2026-05-24T10:15:30Z",
            Duration::ZERO,
            "2026-05-24T10:15:30Z",
        ),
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
            wake,
            publisher,
        }
    }

    fn checker(&self, now: OffsetDateTime) -> Checker<Arc<FakeHolodex>, TestKv> {
        let parts = Parts {
            pool: self.database.pool.clone(),
            holodex: Arc::clone(&self.holodex),
            kv: Arc::new(TestKv::default()),
            publisher: self.publisher.clone(),
            targets: watch::channel(Targets::default()).1,
        };
        let settings = Settings {
            interval: Duration::from_mins(1),
        };
        Checker::assemble(settings, parts, Clock::paused(now))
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
    let mut families = hololive_shared::exposition::Families::default();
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
    assert!(matches!(outcome, Err(Error::Holodex(_))), "{outcome:?}");
    assert_eq!(harness.deliveries().await, Vec::new());
}
