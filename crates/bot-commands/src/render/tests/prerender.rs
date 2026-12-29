use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_api_shared::scheduleposter::PublishedSchedule;
use hololive_store::member::{CalendarEntry, Member};
use time::macros::{date, datetime};
use time::{Date, OffsetDateTime};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::schedule::until;
use super::support::{
    FakeCalendar, FakeSchedule, PHOTO_HOST, Rig, card_schedule, extracted_page, member, photos,
};
use crate::render::calendar::CalendarMonth;
use crate::render::metrics::{CacheName, Mode, Outcome, Path, PrerenderKind};
use crate::render::prerender::{
    Dirty, INTERVAL, Prerenderer, RETRY_DELAY, Sources, adjacent_months,
};
use crate::render::schedule::Schedule;

#[derive(Debug, thiserror::Error)]
#[error("unavailable")]
struct Unavailable;

#[derive(Default)]
struct Stub {
    members: Mutex<Vec<Member>>,
    members_fail: AtomicBool,
    fail_months: Mutex<Vec<u8>>,
    fail_cards: Mutex<Vec<String>>,
    posters: HashMap<String, i64>,
    months: Mutex<Vec<String>>,
    channels: Mutex<Vec<String>>,
    days: Mutex<Vec<Date>>,
    loads: Mutex<Vec<Instant>>,
    card_delay: Duration,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Stub {
    fn take_months(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.months))
    }

    fn take_channels(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.channels))
    }
}

impl Sources for Arc<Stub> {
    type Error = Unavailable;

    fn calendar_entries(
        &self,
        month: CalendarMonth,
    ) -> impl Future<Output = Result<Vec<CalendarEntry>, Unavailable>> + Send {
        lock(&self.months).push(format!("{}-{:02}", month.year, month.month));
        let failed = lock(&self.fail_months).contains(&month.month);
        std::future::ready(if failed {
            Err(Unavailable)
        } else {
            Ok(Vec::new())
        })
    }

    fn members(&self) -> impl Future<Output = Result<Vec<Member>, Unavailable>> + Send {
        let failed = self.members_fail.load(Ordering::SeqCst);
        std::future::ready(if failed {
            Err(Unavailable)
        } else {
            Ok(lock(&self.members).clone())
        })
    }

    fn published_card(
        &self,
        member: &Member,
        day: Date,
    ) -> impl Future<Output = Result<Option<PublishedSchedule>, Unavailable>> + Send {
        lock(&self.channels).push(member.channel_id.clone());
        lock(&self.days).push(day);
        lock(&self.loads).push(Instant::now());
        let card = self
            .posters
            .get(&member.channel_id)
            .map(|poster| card_schedule(*poster));
        let failed = lock(&self.fail_cards).contains(&member.channel_id);
        let delay = self.card_delay;
        async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            if failed { Err(Unavailable) } else { Ok(card) }
        }
    }
}

const fn kst_evening() -> OffsetDateTime {
    datetime!(2026-12-03 09:00 UTC)
}

struct Setup {
    prerenderer: Arc<Prerenderer<Arc<Stub>>>,
    schedule: Schedule,
    stub: Arc<Stub>,
    rig: Rig,
}

fn setup(stub: Stub) -> Setup {
    let rig = Rig::new(photos());
    let stub = Arc::new(stub);
    let calendar = rig.calendar(Arc::new(FakeCalendar::default()));
    let schedule = rig.schedule(FakeSchedule::new(extracted_page), 64);
    let prerenderer = Prerenderer::new(
        Arc::clone(&stub),
        calendar,
        schedule.clone(),
        Arc::clone(&rig.metrics),
    )
    .with_clock(kst_evening);
    Setup {
        prerenderer: Arc::new(prerenderer),
        schedule,
        stub,
        rig,
    }
}

fn graduated(mut m: Member) -> Member {
    m.is_graduated = true;
    m
}

fn two_active() -> Stub {
    Stub {
        members: Mutex::new(vec![
            member(1, "UCactive1", "Active1"),
            member(2, "UCactive2", "Active2"),
        ]),
        posters: HashMap::from([("UCactive1".to_owned(), 10), ("UCactive2".to_owned(), 20)]),
        ..Stub::default()
    }
}

const PAGES: usize = 7;

#[tokio::test]
async fn the_first_run_covers_adjacent_months_and_active_members() {
    let s = setup(Stub {
        members: Mutex::new(vec![
            member(1, "UCactive1", "Active1"),
            graduated(member(2, "UCgraduated", "Graduated")),
            member(3, "UCactive2", "Active2"),
        ]),
        posters: HashMap::from([("UCactive1".to_owned(), 10), ("UCgraduated".to_owned(), 20)]),
        ..Stub::default()
    });
    assert_eq!(s.prerenderer.run_once().await, (3 * PAGES, 1));
    assert_eq!(s.stub.take_months(), ["2026-12", "2027-01", "2026-11"]);
    assert_eq!(s.stub.take_channels(), ["UCactive1", "UCactive2"]);
    assert_eq!(*lock(&s.stub.days), [date!(2026 - 12 - 03); 2]);
    assert_eq!(
        s.rig
            .metrics
            .dirty_items(PrerenderKind::Calendar, Mode::Full),
        3
    );
    assert_eq!(
        s.rig
            .metrics
            .dirty_items(PrerenderKind::Schedule, Mode::Full),
        2
    );
}

#[tokio::test]
async fn a_failed_month_does_not_stop_the_others() {
    let s = setup(Stub {
        fail_months: Mutex::new(vec![1]),
        ..Stub::default()
    });
    assert_eq!(s.prerenderer.run_once().await, (2 * PAGES, 0));
    assert_eq!(s.stub.take_months(), ["2026-12", "2027-01", "2026-11"]);
}

#[tokio::test]
async fn a_failed_month_is_retried_on_the_next_cycle() {
    let s = setup(Stub {
        fail_months: Mutex::new(vec![1]),
        ..Stub::default()
    });
    s.prerenderer.run_once().await;
    s.stub.take_months();
    assert_eq!(s.prerenderer.run_once().await, (0, 0));
    s.prerenderer.requeue_due(Instant::now() + RETRY_DELAY);
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_months(), ["2027-01"]);
}

#[tokio::test]
async fn only_a_card_that_failed_to_load_is_retried_on_the_next_cycle() {
    let s = setup(Stub {
        fail_cards: Mutex::new(vec!["UCactive2".to_owned()]),
        ..two_active()
    });
    assert_eq!(s.prerenderer.run_once().await, (3 * PAGES, 1));
    s.stub.take_months();
    s.stub.take_channels();
    lock(&s.stub.fail_cards).clear();
    s.prerenderer.requeue_due(Instant::now() + RETRY_DELAY);
    assert_eq!(s.prerenderer.run_once().await, (0, 1));
    assert_eq!(s.stub.take_months(), Vec::<String>::new());
    assert_eq!(s.stub.take_channels(), ["UCactive2"]);
    s.prerenderer.requeue_due(Instant::now() + INTERVAL);
    assert_eq!(s.prerenderer.run_once().await, (0, 0));
    assert_eq!(s.stub.take_channels(), Vec::<String>::new());
}

#[tokio::test]
async fn a_card_whose_photo_failed_is_retried_on_the_next_cycle() {
    let mut unreachable = member(1, "UCphoto", "Photo");
    unreachable.photo = format!("http://{PHOTO_HOST}:9/avatar");
    let s = setup(Stub {
        members: Mutex::new(vec![unreachable]),
        posters: HashMap::from([("UCphoto".to_owned(), 10)]),
        ..Stub::default()
    });
    assert_eq!(s.prerenderer.run_once().await, (3 * PAGES, 0));
    s.stub.take_channels();
    s.prerenderer.requeue_due(Instant::now() + RETRY_DELAY);
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_channels(), ["UCphoto"]);
}

impl Stub {
    fn fail_everything(&self) {
        *lock(&self.fail_months) = vec![12, 1, 11];
        *lock(&self.fail_cards) = vec!["UCfail".to_owned()];
    }

    fn recover(&self) {
        lock(&self.fail_months).clear();
        lock(&self.fail_cards).clear();
    }

    fn load_minutes_since(&self, start: Instant) -> Vec<u64> {
        lock(&self.loads)
            .iter()
            .filter_map(|at| at.checked_duration_since(start))
            .map(|elapsed| elapsed.as_secs() / 60)
            .collect()
    }
}

fn failing_member() -> Setup {
    let s = setup(Stub {
        members: Mutex::new(vec![member(1, "UCfail", "Fail")]),
        ..Stub::default()
    });
    s.stub.fail_everything();
    s
}

fn spawn_run(s: &Setup, shutdown: &CancellationToken) -> tokio::task::JoinHandle<()> {
    let (prerenderer, shutdown) = (Arc::clone(&s.prerenderer), shutdown.clone());
    tokio::spawn(async move { prerenderer.run(&shutdown).await })
}

#[tokio::test(start_paused = true)]
async fn failed_items_are_retried_soon_with_growing_gaps() {
    let s = failing_member();
    let (started, shutdown) = (Instant::now(), CancellationToken::new());
    let task = spawn_run(&s, &shutdown);
    tokio::time::sleep(Duration::from_mins(89)).await;
    shutdown.cancel();
    task.await.expect("join");
    assert_eq!(
        s.stub.load_minutes_since(started),
        [0, 1, 3, 7, 15, 30, 46, 60]
    );
}

#[tokio::test(start_paused = true)]
async fn a_lasting_failure_does_not_slow_the_retry_of_a_new_one() {
    let s = failing_member();
    lock(&s.stub.members).push(member(2, "UCnew", "New"));
    let shutdown = CancellationToken::new();
    let task = spawn_run(&s, &shutdown);
    tokio::time::sleep(Duration::from_mins(65)).await;
    s.stub.take_channels();
    lock(&s.stub.fail_cards).push("UCnew".to_owned());
    s.prerenderer.mark_schedule_channel_dirty("UCnew");
    tokio::time::sleep(Duration::from_mins(5)).await;
    shutdown.cancel();
    task.await.expect("join");
    assert_eq!(s.stub.take_channels(), ["UCnew"; 3]);
}

#[tokio::test(start_paused = true)]
async fn a_new_change_restores_the_first_retry_delay() {
    let s = failing_member();
    let shutdown = CancellationToken::new();
    let task = spawn_run(&s, &shutdown);
    tokio::time::sleep(Duration::from_mins(65)).await;
    s.stub.take_channels();
    s.prerenderer.mark_schedule_channel_dirty("UCfail");
    tokio::time::sleep(Duration::from_mins(5)).await;
    shutdown.cancel();
    task.await.expect("join");
    assert_eq!(s.stub.take_channels(), ["UCfail"; 3]);
}

#[tokio::test(start_paused = true)]
async fn a_member_that_left_is_not_retried_and_starts_over_when_back() {
    let s = failing_member();
    let (started, shutdown) = (Instant::now(), CancellationToken::new());
    let task = spawn_run(&s, &shutdown);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let roster = std::mem::take(&mut *lock(&s.stub.members));
    tokio::time::sleep(Duration::from_mins(29)).await;
    *lock(&s.stub.members) = roster;
    tokio::time::sleep(Duration::from_secs(150)).await;
    shutdown.cancel();
    task.await.expect("join");
    assert_eq!(s.stub.load_minutes_since(started), [0, 30, 31]);
}

#[tokio::test(start_paused = true)]
async fn new_work_goes_before_retries_that_are_already_due() {
    let stub = Stub {
        members: Mutex::new(vec![member(1, "UCfail", "Fail"), member(2, "UCnew", "New")]),
        card_delay: Duration::from_secs(50),
        ..Stub::default()
    };
    stub.fail_everything();
    let s = setup(stub);
    let shutdown = CancellationToken::new();
    let task = spawn_run(&s, &shutdown);
    tokio::time::sleep(Duration::from_secs(90)).await;
    s.prerenderer.mark_schedule_channel_dirty("UCnew");
    s.stub.take_months();
    s.stub.take_channels();
    tokio::time::sleep(Duration::from_secs(45)).await;
    assert_eq!(s.stub.take_channels(), ["UCnew"]);
    assert_eq!(s.stub.take_months(), Vec::<String>::new());
    shutdown.cancel();
    task.await.expect("join");
}

#[tokio::test]
async fn members_sharing_a_channel_are_retried_until_all_succeed() {
    let mut unreachable = member(1, "UCshared", "First");
    unreachable.photo = format!("http://{PHOTO_HOST}:9/avatar");
    let s = setup(Stub {
        members: Mutex::new(vec![unreachable, member(2, "UCshared", "Second")]),
        posters: HashMap::from([("UCshared".to_owned(), 10)]),
        ..Stub::default()
    });
    assert_eq!(s.prerenderer.run_once().await, (3 * PAGES, 1));
    s.stub.take_channels();
    s.prerenderer.requeue_due(Instant::now() + RETRY_DELAY);
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_channels(), ["UCshared"; 2]);
}

#[tokio::test]
async fn a_failed_member_load_is_retried_after_a_minute() {
    let s = setup(Stub {
        members: Mutex::new(vec![member(1, "UCactive", "Active")]),
        ..Stub::default()
    });
    s.stub.members_fail.store(true, Ordering::SeqCst);
    let shutdown = CancellationToken::new();
    let task = spawn_run(&s, &shutdown);
    let drawn = (CacheName::Calendar, Path::Prewarm, Outcome::Rendered);
    until(|| s.rig.metrics.durations(drawn) == 3 * PAGES as u64).await;
    tokio::time::pause();
    s.stub.members_fail.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(50)).await;
    assert_eq!(s.stub.take_channels(), Vec::<String>::new());
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(s.stub.take_channels(), ["UCactive"]);
    shutdown.cancel();
    task.await.expect("join");
}

#[test]
fn months_outside_the_window_are_not_drawn() {
    let january = adjacent_months(datetime!(2027-01-10 09:00 UTC));
    let month = |year, month| CalendarMonth { year, month };
    let dirty = Dirty {
        calendar_months: [month(2026, 11), month(2026, 12)].into(),
        ..Dirty::default()
    };
    let (targets, _) = dirty.calendar_targets(&january, &std::collections::BTreeSet::new());
    assert_eq!(targets, [month(2026, 12)]);
}

#[tokio::test(start_paused = true)]
async fn new_work_does_not_wait_for_items_that_keep_failing() {
    let s = failing_member();
    lock(&s.stub.members).push(member(2, "UCnew", "New"));
    let shutdown = CancellationToken::new();
    let task = spawn_run(&s, &shutdown);
    tokio::time::sleep(Duration::from_secs(1)).await;
    s.stub.take_months();
    s.stub.take_channels();
    s.prerenderer.mark_schedule_channel_dirty("UCnew");
    tokio::time::sleep(Duration::from_secs(1)).await;
    shutdown.cancel();
    task.await.expect("join");
    assert_eq!(s.stub.take_months(), Vec::<String>::new());
    assert_eq!(s.stub.take_channels(), ["UCnew"]);
}

#[tokio::test(start_paused = true)]
async fn a_clean_cycle_restores_the_first_retry_delay() {
    let s = failing_member();
    let (started, shutdown) = (Instant::now(), CancellationToken::new());
    let task = spawn_run(&s, &shutdown);
    tokio::time::sleep(Duration::from_mins(4)).await;
    assert_eq!(s.stub.load_minutes_since(started), [0, 1, 3]);

    tokio::time::resume();
    s.stub.recover();
    s.prerenderer.trigger();
    until(|| lock(&s.stub.loads).len() == 4).await;
    tokio::time::pause();
    s.stub.fail_everything();
    let failed_again = Instant::now();
    s.prerenderer.trigger();
    tokio::time::sleep(Duration::from_mins(2)).await;
    shutdown.cancel();
    task.await.expect("join");
    assert_eq!(s.stub.load_minutes_since(failed_again), [0, 1]);
}

#[tokio::test]
async fn a_trigger_wakes_the_background_loop() {
    let s = setup(Stub {
        members: Mutex::new(vec![member(1, "UCtrigger", "Trigger")]),
        posters: HashMap::from([("UCtrigger".to_owned(), 1)]),
        ..Stub::default()
    });
    let shutdown = CancellationToken::new();
    let task = spawn_run(&s, &shutdown);
    until(|| lock(&s.stub.channels).len() == 1).await;
    s.prerenderer.trigger();
    until(|| lock(&s.stub.channels).len() == 2).await;
    shutdown.cancel();
    task.await.expect("join");
}

#[tokio::test]
async fn a_dirty_channel_refreshes_only_that_channel() {
    let s = setup(two_active());
    assert_eq!(s.prerenderer.run_once().await, (3 * PAGES, 2));
    s.stub.take_months();
    s.stub.take_channels();
    assert_eq!(s.prerenderer.run_once().await, (0, 0));
    assert_eq!(s.stub.take_months(), Vec::<String>::new());
    assert_eq!(s.stub.take_channels(), Vec::<String>::new());
    let before = (
        s.schedule.generation("UCactive1"),
        s.schedule.generation("UCactive2"),
    );
    s.prerenderer.mark_schedule_channel_dirty("UCactive2");
    assert_eq!(
        (
            s.schedule.generation("UCactive1"),
            s.schedule.generation("UCactive2")
        ),
        (before.0, before.1 + 1)
    );
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_months(), Vec::<String>::new());
    assert_eq!(s.stub.take_channels(), ["UCactive2"]);
    assert_eq!(
        s.rig
            .metrics
            .dirty_items(PrerenderKind::Schedule, Mode::Dirty),
        1
    );
}

#[tokio::test]
async fn member_work_is_requeued_after_a_failed_member_load() {
    let s = setup(two_active());
    s.prerenderer.run_once().await;
    s.stub.take_channels();
    s.stub.members_fail.store(true, Ordering::SeqCst);
    s.prerenderer.mark_schedule_channel_dirty("UCactive1");
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_channels(), Vec::<String>::new());
    s.stub.members_fail.store(false, Ordering::SeqCst);
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_channels(), ["UCactive1"]);
}

#[tokio::test]
async fn a_profile_change_refreshes_the_member_and_its_celebration_months() {
    let mut dec = member(1, "UCdec", "DecMember");
    (dec.birthday, dec.debut_date) = (Some(date!(2000 - 12 - 15)), Some(date!(2020 - 05 - 01)));
    let mut nov = graduated(member(2, "UCnov", "NovGrad"));
    nov.birthday = Some(date!(2000 - 11 - 20));
    let s = setup(Stub {
        members: Mutex::new(vec![dec, nov, member(3, "UCother", "OtherMember")]),
        posters: HashMap::from([
            ("UCdec".to_owned(), 10),
            ("UCnov".to_owned(), 20),
            ("UCother".to_owned(), 30),
        ]),
        ..Stub::default()
    });
    s.prerenderer.run_once().await;
    s.stub.take_months();
    s.stub.take_channels();

    s.prerenderer.mark_member_profile_dirty(1, &[]);
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_months(), ["2026-12"]);
    assert_eq!(s.stub.take_channels(), ["UCdec"]);

    s.prerenderer.mark_member_profile_dirty(2, &[]);
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_months(), ["2026-11"]);
    assert_eq!(s.stub.take_channels(), Vec::<String>::new());

    s.prerenderer.mark_member_profile_dirty(99, &[]);
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_months(), ["2026-12", "2027-01", "2026-11"]);
}

#[tokio::test]
async fn a_photo_change_without_channels_refreshes_every_month_and_active_member() {
    let s = setup(two_active());
    s.prerenderer.run_once().await;
    s.stub.take_months();
    s.stub.take_channels();
    s.prerenderer.mark_member_profile_dirty(0, &[]);
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_months(), ["2026-12", "2027-01", "2026-11"]);
    assert_eq!(s.stub.take_channels(), ["UCactive1", "UCactive2"]);
}
