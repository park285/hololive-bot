use std::future::Future;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use hololive_alarm_core::ledger;
use hololive_db::postgres::{Pool, Querier, Statement};
use hololive_dbtest::TestDatabase;
use hololive_model::contracts::alarm::AlarmKind;
use hololive_model::contracts::alarm::subscription::Subscribe;
use hololive_shared::rfc3339::Timestamp;
use hololive_store::xspaces::{Cookies, ErrorCode};
use time::{Duration, OffsetDateTime};

use super::{Error, Runner};
use crate::subscription::{self, Subscription};
use crate::xspaces::tests::{ROLE, cookies, session_state, sessions};
use crate::xspaces::{CollectionError, Collector, Config, Observation, Starts, Target};

const X_SPACE_EVENTS: Statement = Statement::asset(include_str!("../tests/x_space_events.sql"));
const DELIVERIES: Statement = Statement::asset(include_str!("../tests/deliveries.sql"));
const COLLISIONS: Statement = Statement::asset(include_str!("../tests/collisions.sql"));
const KEY: u8 = 7;
const CYCLE: Duration = Duration::minutes(3);

#[derive(Default)]
struct Scripted {
    observations: Mutex<Vec<Observation>>,
    failure: Mutex<Option<ErrorCode>>,
    calls: AtomicUsize,
}

impl Scripted {
    fn fail(&self, failure: Option<ErrorCode>) {
        *self.failure.lock().expect("failure lock") = failure;
    }

    fn retitle(&self, title: &str) {
        for observation in self
            .observations
            .lock()
            .expect("observations lock")
            .iter_mut()
        {
            title.clone_into(&mut observation.title);
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Collector for Scripted {
    fn collect(
        &self,
        _cookies: &Cookies,
        _user_ids: &[String],
    ) -> impl Future<Output = Result<Vec<Observation>, CollectionError>> + Send {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let failure = *self.failure.lock().expect("failure lock");
        std::future::ready(failure.map_or_else(
            || Ok(self.observations.lock().expect("observations lock").clone()),
            |code| {
                let mut error = CollectionError::new(code);
                if code == ErrorCode::RateLimited {
                    error.cooldown = std::time::Duration::from_secs(180);
                }
                Err(error)
            },
        ))
    }
}

struct Fixture {
    db: TestDatabase,
    runner: Runner<Scripted>,
}

fn channel() -> String {
    format!("UC{}", "a".repeat(22))
}

impl Fixture {
    async fn new(started_at: OffsetDateTime) -> Self {
        let db = TestDatabase::new().await;
        let admin = subscription::Store::new(db.pool().clone());
        for room in ["room-a", "room-b"] {
            let request = Subscribe {
                room_id: room.to_owned(),
                channel_id: channel(),
                alarm_types: vec![AlarmKind::Live],
                ..Subscribe::default()
            };
            let subscription = Subscription::parse(&request).expect("subscription");
            admin.subscribe(&subscription).await.expect("subscribe");
        }
        let pool = db.open_role_pool(ROLE).await;
        let runner = runner(&pool, started_at);
        Self { db, runner }
    }

    async fn submit(&self, cookies: &Cookies, expected_revision: i64) {
        let accepted = sessions(self.db.pool(), KEY)
            .submit(cookies, expected_revision)
            .await
            .expect("submit");
        assert!(accepted);
    }

    async fn count(&self, statement: &Statement) -> i64 {
        let lease = self.db.pool().acquire().await.expect("lease");
        lease.query_one(statement, &[]).await.expect("count").get(0)
    }

    async fn state(&self) -> [String; 4] {
        session_state(self.db.pool()).await
    }

    fn collector(&self) -> &Scripted {
        &self.runner.collector
    }
}

fn runner(pool: &Pool, started_at: OffsetDateTime) -> Runner<Scripted> {
    let config = Config {
        targets: vec![Target {
            user_id: "123".to_owned(),
            channel_id: channel(),
        }],
        poll_seconds: 120,
    };
    let observation = Observation {
        space_id: "1space".to_owned(),
        creator_id: "123".to_owned(),
        title: "최초 제목".to_owned(),
        started_at: Timestamp::new(started_at).expect("timestamp"),
    };
    Runner {
        config,
        sessions: sessions(pool, KEY),
        starts: Starts::new(pool.clone()),
        rooms: subscription::Store::new(pool.clone()),
        publisher: ledger::Publisher::new(
            ledger::Store::new(pool.clone()),
            std::sync::Arc::default(),
            1000,
        ),
        collector: Scripted {
            observations: Mutex::new(vec![observation]),
            ..Scripted::default()
        },
    }
}

fn collection(result: Result<(), Error>) -> ErrorCode {
    match result {
        Err(Error::Collection(failure)) => failure.code,
        other => panic!("expected collection failure, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_publishes_once_with_its_first_title() {
    let mut now = OffsetDateTime::now_utc();
    let fixture = Fixture::new(now).await;
    fixture.submit(&cookies('a', 'b'), 0).await;
    fixture.runner.run_once(now).await.expect("first cycle");
    assert_eq!(fixture.state().await[..2], ["connected", "accepted"]);

    fixture.collector().retitle("바뀐 제목");
    now += CYCLE;
    fixture.runner.run_once(now).await.expect("second cycle");
    assert_eq!(fixture.count(&X_SPACE_EVENTS).await, 1);
    assert_eq!(fixture.count(&DELIVERIES).await, 2);
    assert_eq!(fixture.count(&COLLISIONS).await, 0);
}

#[test]
fn future_tolerance_is_inclusive_at_sixty_seconds() {
    let observed_at = OffsetDateTime::from_unix_timestamp(1_800_000_000).expect("timestamp");
    let target = Target {
        user_id: "123".to_owned(),
        channel_id: channel(),
    };
    for (seconds, expected) in [
        (59, true),
        (60, true),
        (61, false),
        (-900, true),
        (-901, false),
    ] {
        let started_at =
            Timestamp::new(observed_at + Duration::seconds(seconds)).expect("timestamp");
        let space = target.space("1space".to_owned(), "Title".to_owned(), started_at);
        assert_eq!(
            super::fresh(&space, observed_at, super::FRESH_PAST),
            expected,
            "{seconds}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_space_seen_late_during_candidate_collection_is_not_lost() {
    let (fixture, now) = short_space_fixture().await;
    observe_short_space(&fixture, now).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_space_seen_late_during_active_collection_is_not_lost() {
    let (fixture, now) = short_space_fixture().await;
    fixture
        .runner
        .run_once(now - CYCLE)
        .await
        .expect("promote only");
    assert_eq!(fixture.count(&DELIVERIES).await, 0);
    observe_short_space(&fixture, now).await;
}

async fn short_space_fixture() -> (Fixture, OffsetDateTime) {
    let now = OffsetDateTime::now_utc();
    let fixture = Fixture::new(now + Duration::seconds(70)).await;
    fixture.submit(&cookies('a', 'b'), 0).await;
    (fixture, now)
}

async fn observe_short_space(fixture: &Fixture, now: OffsetDateTime) {
    let calls = fixture.collector().calls();
    let poll = super::PollTime {
        started_at: now,
        timer: std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(80))
            .expect("poll started earlier"),
    };
    fixture
        .runner
        .run_poll(poll)
        .await
        .expect("slow observation");
    fixture
        .collector()
        .observations
        .lock()
        .expect("observations")
        .clear();
    verify_next_poll(fixture, now, calls).await;
    assert_eq!(fixture.count(&X_SPACE_EVENTS).await, 1);
    assert_eq!(fixture.count(&DELIVERIES).await, 2);
}

async fn verify_next_poll(fixture: &Fixture, now: OffsetDateTime, calls: usize) {
    fixture
        .runner
        .run_once(now + Duration::seconds(119))
        .await
        .expect("not due");
    assert_eq!(fixture.collector().calls(), calls + 1);
    fixture
        .runner
        .run_once(now + Duration::seconds(120))
        .await
        .expect("after space ended");
    assert_eq!(fixture.collector().calls(), calls + 2);
}

async fn cycle(
    fixture: &Fixture,
    now: &mut OffsetDateTime,
    failure: Option<ErrorCode>,
) -> Result<(), Error> {
    fixture.collector().fail(failure);
    *now += CYCLE;
    fixture.runner.run_once(*now).await
}

#[tokio::test(flavor = "multi_thread")]
async fn authentication_needs_two_strikes_before_it_waits_for_a_candidate() {
    let mut now = OffsetDateTime::now_utc();
    let fixture = Fixture::new(now).await;
    fixture.submit(&cookies('a', 'b'), 0).await;
    fixture.runner.run_once(now).await.expect("connect");

    let pending = cycle(&fixture, &mut now, Some(ErrorCode::Authentication)).await;
    assert_eq!(collection(pending), ErrorCode::AuthenticationPending);
    assert_eq!(fixture.state().await[0], "error");
    assert_eq!(fixture.state().await[2], "authentication_pending");
    let calls = fixture.collector().calls();
    fixture
        .runner
        .run_once(now)
        .await
        .expect("waits for next check");
    assert_eq!(fixture.collector().calls(), calls);

    cycle(&fixture, &mut now, None).await.expect("recovered");
    assert_eq!(fixture.state().await[0], "connected");
    assert_eq!(fixture.state().await[2], "");

    for code in [
        ErrorCode::Authentication,
        ErrorCode::Upstream,
        ErrorCode::Authentication,
    ] {
        cycle(&fixture, &mut now, Some(code))
            .await
            .expect_err("collection fails");
        assert_eq!(fixture.state().await[0], "error");
    }
    let confirmed = cycle(&fixture, &mut now, Some(ErrorCode::Authentication)).await;
    assert_eq!(collection(confirmed), ErrorCode::Authentication);
    assert_eq!(fixture.state().await[0], "auth_required");

    let calls = fixture.collector().calls();
    cycle(&fixture, &mut now, None).await.expect("stays idle");
    assert_eq!(fixture.collector().calls(), calls);

    fixture.submit(&cookies('a', 'b'), 1).await;
    fixture
        .runner
        .run_once(now)
        .await
        .expect("candidate promoted");
    assert_eq!(fixture.state().await[0], "connected");
}

#[tokio::test(flavor = "multi_thread")]
async fn active_and_candidate_rate_limits_start_when_the_delayed_response_arrives() {
    for active in [false, true] {
        let now = OffsetDateTime::now_utc();
        let fixture = Fixture::new(now).await;
        fixture.submit(&cookies('a', 'b'), 0).await;
        if active {
            fixture.runner.run_once(now - CYCLE).await.expect("promote");
        }
        fixture.collector().fail(Some(ErrorCode::RateLimited));
        let poll = super::PollTime {
            started_at: now,
            timer: std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(80))
                .unwrap(),
        };
        assert_eq!(
            collection(fixture.runner.run_poll(poll).await),
            ErrorCode::RateLimited
        );
        let next = fixture
            .runner
            .sessions
            .snapshot()
            .await
            .unwrap()
            .next_check_at
            .unwrap();
        let next = OffsetDateTime::from(next);
        assert!(next >= now + Duration::seconds(260) - Duration::milliseconds(1));
        let calls = fixture.collector().calls();
        fixture
            .runner
            .run_once(next - Duration::milliseconds(1))
            .await
            .unwrap();
        assert_eq!(fixture.collector().calls(), calls);
        fixture.collector().fail(None);
        fixture.runner.run_once(next).await.unwrap();
        assert_eq!(fixture.collector().calls(), calls + 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn candidate_failures_cool_down_or_reject() {
    let now = OffsetDateTime::now_utc();
    let fixture = Fixture::new(now).await;
    fixture.submit(&cookies('a', 'b'), 0).await;
    fixture.collector().fail(Some(ErrorCode::Upstream));
    assert_eq!(
        collection(fixture.runner.run_once(now).await),
        ErrorCode::Upstream
    );
    assert_eq!(fixture.state().await[1..], ["pending", "", "upstream"]);
    let calls = fixture.collector().calls();
    fixture.runner.run_once(now).await.expect("cooling down");
    assert_eq!(fixture.collector().calls(), calls);

    fixture.collector().fail(Some(ErrorCode::Authentication));
    fixture
        .runner
        .run_once(now + CYCLE)
        .await
        .expect("rejected candidate has no active");
    assert_eq!(
        fixture.state().await[1..],
        ["rejected", "", "authentication"]
    );
    assert_eq!(fixture.count(&DELIVERIES).await, 0);
}

async fn published_with_long_poll(age: Duration) -> i64 {
    let now = OffsetDateTime::now_utc();
    let mut fixture = Fixture::new(now - age).await;
    fixture.runner.config.poll_seconds = 1800;
    fixture.submit(&cookies('a', 'b'), 0).await;
    fixture.runner.run_once(now).await.expect("cycle");
    fixture.count(&DELIVERIES).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_within_one_long_poll_interval_is_published() {
    assert_eq!(published_with_long_poll(Duration::minutes(25)).await, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_older_than_the_poll_interval_is_not_backfilled() {
    assert_eq!(published_with_long_poll(Duration::minutes(40)).await, 0);
}
