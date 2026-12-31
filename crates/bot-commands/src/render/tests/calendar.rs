use std::assert_matches;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use hololive_model::contracts::alarm::CelebrationKind;
use hololive_render_calendar::{Page, PageKind, RenderError, Theme};
use hololive_store::member::CalendarEntry;

use super::schedule::until;
use super::support::{
    FakeCalendar, Hold, PhotoServer, Reply, Rig, Route, always, birthday, entry, member, png,
};
use crate::render::calendar::{Calendar, CalendarConfig, CalendarError, CalendarMonth};
use crate::render::draw::CalendarDraw;
use crate::render::metrics::{CacheName, Lookup, Path};

const THEME: Theme = Theme::PrismDaylight;

const fn month() -> CalendarMonth {
    CalendarMonth {
        year: 2026,
        month: 6,
    }
}

#[tokio::test]
async fn a_month_is_rendered_once_and_then_served_from_memory() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let rig = Rig::new(server.photos());
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let entries = birthday("페코라", server.url("/avatar=s88-c"));
    let month = month();
    let mut first = calendar
        .render_with_theme(month, THEME, &entries)
        .await
        .expect("first");
    first[0] = Bytes::from_static(b"changed");
    let second = calendar
        .render_with_theme(month, THEME, &entries)
        .await
        .expect("second");
    assert!(second[0].starts_with(super::support::PNG_SIGNATURE));
    assert_eq!((server.traffic.requests(), fake.calls()), (1, 1));
    assert_eq!(fake.photo_seen(), [true]);
}

#[tokio::test]
async fn concurrent_cold_renders_share_one_photo_fetch_and_one_draw() {
    let hold = Hold::new("/");
    let server = PhotoServer::start_with(always(Reply::Png), Some(hold.clone())).await;
    let rig = Rig::new(server.photos());
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let entries = birthday("페코라", server.url("/avatar=s88-c"));
    let month = month();
    let tasks: Vec<_> = (0..12)
        .map(|_| {
            let (calendar, entries) = (calendar.clone(), entries.clone());
            tokio::spawn(async move { calendar.render_with_theme(month, THEME, &entries).await })
        })
        .collect();
    server.traffic.wait_for(1).await;
    hold.release();
    for task in tasks {
        let pages = task.await.expect("join").expect("render");
        assert_eq!(pages.len(), 1);
    }
    assert_eq!((server.traffic.requests(), fake.calls()), (1, 1));
}

#[tokio::test]
async fn changed_entries_render_again() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let rig = Rig::new(server.photos());
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let month = month();
    let photo = server.url("/avatar=s88-c");
    calendar
        .render_with_theme(month, THEME, &birthday("페코라", photo.clone()))
        .await
        .expect("first");
    calendar
        .render_with_theme(month, THEME, &birthday("미코", photo))
        .await
        .expect("changed");
    assert_eq!((server.traffic.requests(), fake.calls()), (1, 2));
}

#[tokio::test]
async fn a_page_over_the_photo_limit_is_never_cached_or_prewarmed() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let rig = Rig::new(server.photos());
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let month = month();
    let entries: Vec<CalendarEntry> = (0..25)
        .flat_map(|i| {
            birthday(
                &format!("member-{i}"),
                server.url(&format!("/avatar-{i}=s88-c")),
            )
        })
        .collect();
    for _ in 0..2 {
        calendar
            .render_with_theme(month, THEME, &entries)
            .await
            .expect("render");
    }
    assert_eq!(prewarmed(&calendar, &entries).await, (0, true));
    assert_eq!((server.traffic.requests(), fake.calls()), (24, 2));
}

fn celebrations(server: &PhotoServer, kind: CelebrationKind, count: i32) -> Vec<CalendarEntry> {
    (1..=count)
        .map(|day| {
            let mut m = member(day, "UCpage", "Page");
            m.photo = server.url(&format!("/{}-{day}=s88-c", kind.into_str()));
            entry(kind, day, m)
        })
        .collect()
}

#[tokio::test]
async fn pages_within_the_photo_limit_are_cached_even_when_the_month_exceeds_it() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let rig = Rig::new(server.photos());
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let entries = [
        celebrations(&server, CelebrationKind::Birthday, 13),
        celebrations(&server, CelebrationKind::Anniversary, 12),
    ]
    .concat();
    for _ in 0..2 {
        let pages = calendar
            .render_with_theme(month(), THEME, &entries)
            .await
            .expect("render");
        assert_eq!(pages.len(), 2);
    }
    assert_eq!((server.traffic.requests(), fake.calls()), (25, 2));
    assert_eq!(
        calendar.prewarm(month(), &entries).await.expect("prewarm"),
        2 * (Theme::POOL.len() - 1)
    );
}

#[tokio::test]
async fn a_month_missing_a_photo_is_served_again_without_a_redraw() {
    let server =
        PhotoServer::start(always(Reply::Body("text/plain", b"not an image".to_vec()))).await;
    let rig = Rig::new(server.photos());
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let month = month();
    let entries = birthday("페코라", server.url("/avatar=s88-c"));
    for _ in 0..2 {
        calendar
            .render_with_theme(month, THEME, &entries)
            .await
            .expect("render");
    }
    assert_eq!((server.traffic.requests(), fake.calls()), (1, 1));
    assert_eq!(fake.photo_seen(), [false]);
}

#[tokio::test]
async fn a_blocked_photo_url_is_never_requested() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let rig = Rig::new(server.photos());
    let fake = Arc::new(FakeCalendar::default());
    let month = month();
    let entries = birthday("페코라", "http://127.0.0.1/avatar=s88-c".to_owned());
    let pages = rig
        .calendar(fake.clone())
        .render_with_theme(month, THEME, &entries)
        .await;
    assert_eq!(pages.expect("render").len(), 1);
    assert_eq!(server.traffic.requests(), 0);
    assert_eq!(fake.photo_seen(), [false]);
}

#[tokio::test]
async fn a_render_started_before_a_generation_bump_is_not_cached() {
    let hold = Hold::new("/v1");
    let server = PhotoServer::start_with(always(Reply::Png), Some(hold.clone())).await;
    let rig = Rig::new(server.photos());
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let month = month();
    let v1 = birthday("세대1", server.url("/v1-avatar"));
    let v2 = birthday("세대2", server.url("/v2-avatar"));
    let old = {
        let (calendar, v1) = (calendar.clone(), v1.clone());
        tokio::spawn(async move { calendar.render_with_theme(month, THEME, &v1).await })
    };
    server.traffic.wait_for(1).await;
    calendar.advance_all_generations();
    assert_eq!(
        calendar
            .render_with_theme(month, THEME, &v2)
            .await
            .expect("v2")
            .len(),
        1
    );
    hold.release();
    assert_eq!(old.await.expect("join").expect("v1").len(), 1);

    for (entries, draws) in [(&v2, 2), (&v1, 3)] {
        calendar
            .render_with_theme(month, THEME, entries)
            .await
            .expect("again");
        assert_eq!(fake.calls(), draws);
    }
    assert_eq!(rig.metrics.stale_skips(CacheName::Calendar), 1);
}

#[tokio::test]
async fn a_dropped_render_neither_stores_nor_blocks_the_next_one() {
    let hold = Hold::new("/");
    let server = PhotoServer::start_with(always(Reply::Png), Some(hold.clone())).await;
    let rig = Rig::new(server.photos());
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let month = month();
    let entries = birthday("페코라", server.url("/avatar=s88-c"));
    let dropped = {
        let (calendar, entries) = (calendar.clone(), entries.clone());
        tokio::spawn(async move { calendar.render_with_theme(month, THEME, &entries).await })
    };
    server.traffic.wait_for(1).await;
    dropped.abort();
    assert!(dropped.await.is_err_and(|e| e.is_cancelled()));
    hold.release();
    let pages = calendar
        .render_with_theme(month, THEME, &entries)
        .await
        .expect("render");
    assert_eq!(pages.len(), 1);
    assert_eq!((server.traffic.requests(), fake.calls()), (2, 1));
}

type DrawnPage = (PageKind, Vec<i32>);

#[derive(Default)]
struct PageRecorder {
    drawn: Mutex<Vec<DrawnPage>>,
}

impl CalendarDraw for PageRecorder {
    fn draw(&self, page: &Page) -> Result<Vec<u8>, RenderError> {
        let days = page.entries.iter().map(|e| e.day).collect();
        self.drawn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((page.kind, days));
        Ok(png(64, 0))
    }
}

async fn drawn_pages(celebrations: &[(CelebrationKind, i32)]) -> Vec<DrawnPage> {
    let recorder = Arc::new(PageRecorder::default());
    let calendar = Rig::new(super::support::photos()).calendar(recorder.clone());
    let entries: Vec<CalendarEntry> = celebrations
        .iter()
        .map(|&(kind, day)| entry(kind, day, member(day, "UCpage", "Page")))
        .collect();
    let pages = calendar
        .render_with_theme(month(), THEME, &entries)
        .await
        .expect("render");
    let drawn = std::mem::take(
        &mut *recorder
            .drawn
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
    );
    assert_eq!(pages.len(), drawn.len());
    drawn
}

#[tokio::test]
async fn pages_split_birthdays_first_and_keep_entry_order() {
    let mixed = [
        (CelebrationKind::Anniversary, 9),
        (CelebrationKind::Birthday, 4),
        (CelebrationKind::Anniversary, 1),
        (CelebrationKind::Birthday, 2),
    ];
    assert_eq!(
        drawn_pages(&mixed).await,
        [
            (PageKind::Birthday, vec![4, 2]),
            (PageKind::Anniversary, vec![9, 1]),
        ]
    );
    assert_eq!(drawn_pages(&[]).await, [(PageKind::Empty, Vec::new())]);
    assert_eq!(
        drawn_pages(&[(CelebrationKind::Anniversary, 3)]).await,
        [(PageKind::Anniversary, vec![3])]
    );
}

#[tokio::test]
async fn an_invalid_month_is_rejected() {
    let rig = Rig::new(super::support::photos());
    let calendar = rig.calendar(Arc::new(FakeCalendar::default()));
    let bad = CalendarMonth {
        year: 2026,
        month: 13,
    };
    assert_matches!(
        calendar.render_with_theme(bad, THEME, &[]).await,
        Err(CalendarError::InvalidMonth(13)),
    );
}

#[tokio::test]
async fn prewarm_fills_every_theme_once() {
    let rig = Rig::new(super::support::photos());
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let month = month();
    let entries = birthday("테스트", String::new());
    assert_eq!(
        calendar.prewarm(month, &entries).await.expect("prewarm"),
        Theme::POOL.len()
    );
    assert_eq!(calendar.prewarm(month, &entries).await.expect("again"), 0);
    for _ in 0..Theme::POOL.len() + 2 {
        let pages = calendar.render(month, &entries).await.expect("render");
        assert_eq!(pages.len(), 1);
    }
    assert_eq!(fake.calls(), Theme::POOL.len());
}

fn photo_once_healthy(healthy: &AtomicBool) -> Reply {
    if healthy.load(Ordering::SeqCst) {
        Reply::Png
    } else {
        Reply::Body("text/plain", b"not an image".to_vec())
    }
}

async fn prewarmed(calendar: &Calendar, entries: &[CalendarEntry]) -> (usize, bool) {
    match calendar.prewarm(month(), entries).await {
        Ok(warmed) => (warmed, true),
        Err(error) => (error.warmed, false),
    }
}

#[tokio::test]
async fn prewarm_redraws_a_month_held_without_its_photo_once_the_photo_loads() {
    let healthy = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&healthy);
    let route: Route = Arc::new(move |_: &str| photo_once_healthy(&flag));
    let server = PhotoServer::start(route).await;
    let rig = Rig::new(server.photos());
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let entries = birthday("페코라", server.url("/avatar=s88-c"));
    let pool = Theme::POOL.len();
    for _ in 0..2 {
        calendar
            .render_with_theme(month(), THEME, &entries)
            .await
            .expect("render");
    }
    assert_eq!(fake.calls(), 1);
    assert_eq!(prewarmed(&calendar, &entries).await, (pool - 1, false));
    assert_eq!(prewarmed(&calendar, &entries).await, (0, false));
    assert_eq!(fake.calls(), pool);
    healthy.store(true, Ordering::SeqCst);
    assert_eq!(prewarmed(&calendar, &entries).await, (pool, true));
    assert_eq!(fake.calls(), 2 * pool);
}

struct Flaky {
    healthy: Arc<AtomicBool>,
    server: PhotoServer,
    rig: Rig,
}

async fn flaky() -> Flaky {
    let healthy = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&healthy);
    let route: Route = Arc::new(move |_: &str| photo_once_healthy(&flag));
    let server = PhotoServer::start(route).await;
    let rig = Rig::new(server.photos());
    Flaky {
        healthy,
        server,
        rig,
    }
}

#[tokio::test]
async fn a_request_checks_the_photo_before_taking_a_page_prewarmed_without_it() {
    let s = flaky().await;
    let fake = Arc::new(FakeCalendar::default());
    let calendar = s.rig.calendar(fake.clone());
    let entries = birthday("페코라", s.server.url("/avatar=s88-c"));
    let pool = Theme::POOL.len();
    assert_eq!(prewarmed(&calendar, &entries).await, (pool, false));
    for theme in [Theme::POOL[0], Theme::POOL[0], Theme::POOL[1]] {
        calendar
            .render_with_theme(month(), theme, &entries)
            .await
            .expect("still broken");
    }
    assert_eq!((s.server.traffic.requests(), fake.calls()), (3, pool));

    s.healthy.store(true, Ordering::SeqCst);
    calendar
        .render_with_theme(month(), Theme::POOL[2], &entries)
        .await
        .expect("recovered");
    assert_eq!(fake.calls(), pool + 1);
    assert_eq!(fake.photo_seen().last(), Some(&true));
}

#[tokio::test]
async fn a_photo_check_that_ran_out_of_time_is_repeated_on_the_next_request() {
    let phase = Arc::new(AtomicUsize::new(0));
    let current = Arc::clone(&phase);
    let route: Route = Arc::new(move |_: &str| {
        [Reply::Status(503), Reply::Hang, Reply::Png][current.load(Ordering::SeqCst)].clone()
    });
    let server = PhotoServer::start(route).await;
    let rig = Rig::new(server.photos().with_budget(Duration::from_millis(200)));
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let entries = birthday("지연", server.url("/slow-avatar=s88-c"));
    let pool = Theme::POOL.len();
    assert_eq!(prewarmed(&calendar, &entries).await, (pool, false));
    for (next, draws) in [(1, pool), (2, pool + 1)] {
        phase.store(next, Ordering::SeqCst);
        calendar
            .render_with_theme(month(), THEME, &entries)
            .await
            .expect("render");
        assert_eq!(fake.calls(), draws);
    }
    assert_eq!(fake.photo_seen().last(), Some(&true));
}

#[tokio::test]
async fn a_request_joining_a_prewarm_without_the_photo_draws_its_own_page() {
    let s = flaky().await;
    let (fake, open) = FakeCalendar::gated();
    let calendar = s.rig.calendar(fake.clone());
    let entries = birthday("페코라", s.server.url("/avatar=s88-c"));
    let warming = {
        let (calendar, entries) = (calendar.clone(), entries.clone());
        tokio::spawn(async move { prewarmed(&calendar, &entries).await })
    };
    until(|| fake.entered() == 1).await;
    s.healthy.store(true, Ordering::SeqCst);
    let request = tokio::spawn(async move {
        calendar
            .render_with_theme(month(), Theme::POOL[0], &entries)
            .await
    });
    tokio::task::yield_now().await;
    open.send(()).expect("open");
    let pages = request.await.expect("join").expect("render");
    warming.await.expect("prewarm");
    let drawn = fake.photo_seen().iter().position(|seen| *seen);
    let tag = u8::try_from(drawn.expect("a page with the photo")).expect("tag");
    assert_eq!(pages, [Bytes::from(png(64, tag))]);
}

#[tokio::test]
async fn a_page_dropped_by_a_generation_bump_is_reported_as_unfinished() {
    let rig = Rig::new(super::support::photos());
    let (fake, open) = FakeCalendar::gated();
    let calendar = rig.calendar(fake.clone());
    let entries = birthday("세대", String::new());
    let warming = {
        let (calendar, entries) = (calendar.clone(), entries.clone());
        tokio::spawn(async move { prewarmed(&calendar, &entries).await })
    };
    until(|| fake.entered() == 1).await;
    calendar.advance_all_generations();
    open.send(()).expect("open");
    let pool = Theme::POOL.len();
    assert_eq!(warming.await.expect("join"), (pool - 1, false));
    assert_eq!(prewarmed(&calendar, &entries).await, (1, true));
}

#[tokio::test]
async fn one_failed_photo_does_not_stop_the_prewarm_of_its_month() {
    let route: Route = Arc::new(|path: &str| {
        let broken = path.starts_with("/birthday-1");
        [Reply::Png, Reply::Status(503)][usize::from(broken)].clone()
    });
    let server = PhotoServer::start(route).await;
    let rig = Rig::new(server.photos());
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let entries = [
        celebrations(&server, CelebrationKind::Birthday, 2),
        celebrations(&server, CelebrationKind::Anniversary, 2),
    ]
    .concat();
    let pages = 2 * Theme::POOL.len();
    assert_eq!(prewarmed(&calendar, &entries).await, (pages, false));
    assert_eq!(fake.photo_seen(), vec![true; pages]);
    for theme in Theme::POOL {
        calendar
            .render_with_theme(month(), theme, &entries)
            .await
            .expect("render");
    }
    assert_eq!(fake.calls(), pages);
}

#[tokio::test]
async fn prewarm_skips_a_month_whose_photos_run_out_of_time() {
    let server = PhotoServer::start(always(Reply::Hang)).await;
    let rig = Rig::new(server.photos().with_budget(Duration::from_millis(100)));
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let entries = birthday("지연", server.url("/slow-avatar=s88-c"));
    assert_eq!(prewarmed(&calendar, &entries).await, (0, false));
    assert_eq!(fake.calls(), 0);
}

#[tokio::test]
async fn prewarm_and_a_request_share_their_renders() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let rig = Rig::new(server.photos());
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let month = month();
    let entries = birthday("싱글", server.url("/sf-avatar"));
    let (warmed, pages) = tokio::join!(
        calendar.prewarm(month, &entries),
        calendar.render_with_theme(month, THEME, &entries)
    );
    assert!(warmed.expect("prewarm") <= Theme::POOL.len());
    assert_eq!(pages.expect("render").len(), 1);
    assert_eq!(fake.calls(), Theme::POOL.len());
}

#[tokio::test]
async fn lookups_are_counted_per_path() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let rig = Rig::new(server.photos());
    let calendar = rig.calendar(Arc::new(FakeCalendar::default()));
    let month = month();
    let warm = birthday("달력웜", server.url("/cal-warm"));
    let cold = birthday("달력콜드", server.url("/cal-cold"));
    let pool = Theme::POOL.len();
    assert_eq!(
        calendar.prewarm(month, &warm).await.expect("cold prewarm"),
        pool
    );
    assert_eq!(
        calendar.prewarm(month, &warm).await.expect("warm prewarm"),
        0
    );
    calendar
        .render_with_theme(month, THEME, &warm)
        .await
        .expect("warm");
    calendar
        .render_with_theme(month, THEME, &cold)
        .await
        .expect("cold");
    let count = |path, result| rig.metrics.lookups((CacheName::Calendar, path, result));
    assert_eq!(count(Path::Prewarm, Lookup::Miss), pool as u64);
    assert_eq!(count(Path::Prewarm, Lookup::Hit), pool as u64);
    assert_eq!(count(Path::Request, Lookup::Hit), 1);
    assert_eq!(count(Path::Request, Lookup::Miss), 1);
}

#[tokio::test]
async fn the_real_renderer_draws_one_png_page() {
    let config = CalendarConfig {
        strings: None,
        photos: super::support::photos(),
        metrics: Arc::default(),
    };
    let calendar = Calendar::new(config).expect("fonts");
    let month = CalendarMonth {
        year: 2026,
        month: 6,
    };
    for entries in [Vec::new(), birthday("페코라", String::new())] {
        let pages = calendar
            .render_with_theme(month, THEME, &entries)
            .await
            .expect("render");
        assert_eq!(pages.len(), 1);
        super::support::assert_card_png(&pages[0]);
    }
}
