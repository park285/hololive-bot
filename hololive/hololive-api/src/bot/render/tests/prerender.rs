use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use hololive_render::schedulecard::Template;
use hololive_shared::member::{CalendarEntry, Member};
use time::macros::{date, datetime};
use time::{Date, OffsetDateTime};
use tokio_util::sync::CancellationToken;

use super::schedule::until;
use super::support::{
    FakeCalendar, FakeSchedule, Rig, card_schedule, extracted_page, member, photos,
};
use crate::bot::render::calendar::{Calendar, CalendarMonth};
use crate::bot::render::metrics::{Mode, PrerenderKind};
use crate::bot::render::prerender::{Prerenderer, Sources};
use crate::bot::render::schedule::Schedule;
use crate::scheduleposter::Card;

#[derive(Debug, thiserror::Error)]
#[error("unavailable")]
struct Unavailable;

#[derive(Default)]
struct Stub {
    members: Mutex<Vec<Member>>,
    members_fail: AtomicBool,
    fail_month: Option<u8>,
    posters: HashMap<String, i64>,
    months: Mutex<Vec<String>>,
    channels: Mutex<Vec<String>>,
    days: Mutex<Vec<Date>>,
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
        let failed = self.fail_month == Some(month.month);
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
    ) -> impl Future<Output = Result<Option<Card>, Unavailable>> + Send {
        lock(&self.channels).push(member.channel_id.clone());
        lock(&self.days).push(day);
        let card = self.posters.get(&member.channel_id).map(|poster| Card {
            schedule: card_schedule(*poster),
            template: Template::Classic,
        });
        std::future::ready(Ok(card))
    }
}

const fn kst_evening() -> OffsetDateTime {
    datetime!(2026-12-03 09:00 UTC)
}

struct Setup {
    prerenderer: Arc<Prerenderer<Arc<Stub>>>,
    calendar: Calendar,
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
        calendar.clone(),
        schedule.clone(),
        Arc::clone(&rig.metrics),
    )
    .with_clock(kst_evening);
    Setup {
        prerenderer: Arc::new(prerenderer),
        calendar,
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
        fail_month: Some(1),
        ..Stub::default()
    });
    assert_eq!(s.prerenderer.run_once().await, (2 * PAGES, 0));
    assert_eq!(s.stub.take_months(), ["2026-12", "2027-01", "2026-11"]);
}

#[tokio::test]
async fn a_failed_month_is_retried_on_the_next_cycle() {
    let s = setup(Stub {
        fail_month: Some(1),
        ..Stub::default()
    });
    s.prerenderer.run_once().await;
    s.stub.take_months();
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_months(), ["2027-01"]);
}

#[tokio::test]
async fn a_trigger_wakes_the_background_loop() {
    let s = setup(Stub {
        members: Mutex::new(vec![member(1, "UCtrigger", "Trigger")]),
        posters: HashMap::from([("UCtrigger".to_owned(), 1)]),
        ..Stub::default()
    });
    let shutdown = CancellationToken::new();
    let task = {
        let (prerenderer, shutdown) = (Arc::clone(&s.prerenderer), shutdown.clone());
        tokio::spawn(async move { prerenderer.run(&shutdown).await })
    };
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
async fn a_dirty_month_refreshes_only_that_month_and_member_work_is_requeued() {
    let s = setup(two_active());
    s.prerenderer.run_once().await;
    s.stub.take_months();
    s.stub.take_channels();
    let (december, january) = (
        CalendarMonth {
            year: 2026,
            month: 12,
        },
        CalendarMonth {
            year: 2027,
            month: 1,
        },
    );
    let before = (
        s.calendar.generation(december),
        s.calendar.generation(january),
    );
    s.prerenderer.mark_calendar_month_dirty(2026, 12);
    assert_eq!(
        (
            s.calendar.generation(december),
            s.calendar.generation(january)
        ),
        (before.0 + 1, before.1)
    );
    assert_eq!(s.prerenderer.run_once().await, (0, 0));
    assert_eq!(s.stub.take_months(), ["2026-12"]);
    assert_eq!(s.stub.take_channels(), Vec::<String>::new());

    s.stub.members_fail.store(true, Ordering::SeqCst);
    s.prerenderer.mark_schedule_member_dirty(1);
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_channels(), Vec::<String>::new());
    s.stub.members_fail.store(false, Ordering::SeqCst);
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_channels(), ["UCactive1"]);
}

#[tokio::test]
async fn an_invalid_dirty_month_refreshes_every_adjacent_month() {
    let s = setup(Stub::default());
    s.prerenderer.run_once().await;
    s.stub.take_months();
    s.prerenderer.mark_calendar_month_dirty(2026, 13);
    s.prerenderer.run_once().await;
    assert_eq!(s.stub.take_months(), ["2026-12", "2027-01", "2026-11"]);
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
