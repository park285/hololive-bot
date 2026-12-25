use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use hololive_model::contracts::alarm::CelebrationKind;
use hololive_render_calendar::{Page, PageKind, RenderError, Theme};
use hololive_store::member::CalendarEntry;
use hololive_valkey::Valkey;
use hololive_valkey::testvalkey;

use super::support::{
    FakeCalendar, Hold, PhotoServer, Reply, Rig, Route, always, birthday, entry, member, png,
    unique_year,
};
use crate::render::calendar::{
    Calendar, CalendarConfig, CalendarError, CalendarKey, CalendarMonth, RENDER_REVISION,
};
use crate::render::draw::CalendarDraw;
use crate::render::metrics::{CacheName, Lookup, Path, Tier};
use crate::render::record;
use crate::render::shared::SharedCache;

const THEME: Theme = Theme::PrismDaylight;

fn month() -> CalendarMonth {
    CalendarMonth {
        year: unique_year(),
        month: 6,
    }
}

async fn stored(
    rig: &Rig,
    month: CalendarMonth,
    theme: Theme,
    entries: &[CalendarEntry],
) -> Option<Vec<u8>> {
    let key = CalendarKey::new(month, PageKind::Birthday, theme, entries).album_key();
    let store = rig.store.as_ref().expect("store");
    store.get_bytes(&key).await.expect("valkey get")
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
async fn the_shared_cache_serves_other_renderers_until_the_month_changes() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let rig = Rig::shared(server.photos()).await;
    let fake = Arc::new(FakeCalendar::default());
    let month = month();
    let a = birthday("페코라", server.url("/a=s88-c"));
    let b = birthday("미코", server.url("/b=s88-c"));
    let first = rig
        .calendar(fake.clone())
        .render_with_theme(month, THEME, &a)
        .await
        .expect("a");
    let again = rig
        .calendar(fake.clone())
        .render_with_theme(month, THEME, &a)
        .await
        .expect("a again");
    assert_eq!(again, first);
    assert_eq!((server.traffic.requests(), fake.calls()), (1, 1));

    rig.calendar(fake.clone())
        .render_with_theme(month, THEME, &b)
        .await
        .expect("b");
    rig.calendar(fake.clone())
        .render_with_theme(month, THEME, &a)
        .await
        .expect("a replaced");
    assert_eq!(fake.calls(), 3);
    rig.calendar(fake.clone())
        .render_with_theme(month, THEME, &a)
        .await
        .expect("a shared");
    assert_eq!(fake.calls(), 3);
}

#[tokio::test]
async fn a_globally_truncated_month_is_never_cached() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let rig = Rig::shared(server.photos()).await;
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
    assert_eq!((server.traffic.requests(), fake.calls()), (24, 2));
    assert!(stored(&rig, month, THEME, &entries).await.is_none());
}

#[tokio::test]
async fn an_ordinary_photo_failure_is_cached_in_memory_only() {
    let server =
        PhotoServer::start(always(Reply::Body("text/plain", b"not an image".to_vec()))).await;
    let rig = Rig::shared(server.photos()).await;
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
    assert!(stored(&rig, month, THEME, &entries).await.is_none());
    rig.calendar(fake.clone())
        .render_with_theme(month, THEME, &entries)
        .await
        .expect("other");
    assert_eq!(fake.calls(), 2);
}

#[tokio::test]
async fn a_blocked_photo_url_is_never_requested_or_shared() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let rig = Rig::shared(server.photos()).await;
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
    assert!(stored(&rig, month, THEME, &entries).await.is_none());
}

#[tokio::test]
async fn a_render_started_before_a_generation_bump_never_overwrites_the_newer_month() {
    let hold = Hold::new("/v1");
    let server = PhotoServer::start_with(always(Reply::Png), Some(hold.clone())).await;
    let rig = Rig::shared(server.photos()).await;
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

    let record = stored(&rig, month, THEME, &v2).await.expect("stored v2");
    let v2_hash = CalendarKey::new(month, PageKind::Birthday, THEME, &v2).record_hash();
    assert_eq!(record[..32], v2_hash);
    calendar
        .render_with_theme(month, THEME, &v1)
        .await
        .expect("v1 again");
    assert_eq!(fake.calls(), 3);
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
    assert!(matches!(
        calendar.render_with_theme(bad, THEME, &[]).await,
        Err(CalendarError::InvalidMonth(13))
    ));
}

#[tokio::test]
async fn prewarm_fills_every_theme_once_and_survives_a_restart() {
    let rig = Rig::shared(super::support::photos()).await;
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let month = month();
    let entries = birthday("테스트", String::new());
    assert_eq!(
        calendar.prewarm(month, &entries).await.expect("prewarm"),
        Theme::POOL.len()
    );
    for theme in Theme::POOL {
        assert!(
            stored(&rig, month, theme, &entries).await.is_some(),
            "{theme:?}"
        );
    }
    assert_eq!(calendar.prewarm(month, &entries).await.expect("again"), 0);
    let cold = rig.calendar(fake.clone());
    assert_eq!(cold.prewarm(month, &entries).await.expect("cold"), 0);
    for _ in 0..Theme::POOL.len() + 2 {
        assert_eq!(cold.render(month, &entries).await.expect("render").len(), 1);
    }
    assert_eq!(fake.calls(), Theme::POOL.len());
}

#[tokio::test]
async fn prewarm_confirms_shared_albums_without_loading_them_into_memory() {
    let rig = Rig::shared(super::support::photos()).await;
    let fake = Arc::new(FakeCalendar::default());
    let month = month();
    let entries = birthday("테스트", String::new());
    rig.calendar(fake.clone())
        .prewarm(month, &entries)
        .await
        .expect("prewarm");
    let cold = rig.calendar(fake.clone());
    assert_eq!(cold.prewarm(month, &entries).await.expect("cold"), 0);
    assert_eq!(cold.cache_size(), (0, 0));
    let shared_hits = rig.metrics.lookups((
        CacheName::Calendar,
        Tier::Shared,
        Path::Prewarm,
        Lookup::Hit,
    ));
    assert_eq!(shared_hits, Theme::POOL.len() as u64);
    assert_eq!(fake.calls(), Theme::POOL.len());
}

#[tokio::test]
async fn prewarm_overwrites_an_album_of_the_previous_render_revision() {
    let rig = Rig::shared(super::support::photos()).await;
    let fake = Arc::new(FakeCalendar::default());
    let month = month();
    let entries = birthday("테스트", String::new());
    let key = CalendarKey::new(month, PageKind::Birthday, THEME, &entries);
    let previous = record::content_hash(RENDER_REVISION - 1, &key.entries_hash);
    let stale = record::encode(&previous, &super::support::png16()).expect("stale record");
    rig.store
        .as_ref()
        .expect("store")
        .set_bytes(&key.album_key(), &stale, Duration::from_secs(600))
        .await
        .expect("plant a stale album");
    let warmed = rig
        .calendar(fake.clone())
        .prewarm(month, &entries)
        .await
        .expect("prewarm");
    assert_eq!(
        (warmed, fake.calls()),
        (Theme::POOL.len(), Theme::POOL.len())
    );
    let shared = stored(&rig, month, THEME, &entries)
        .await
        .expect("shared album");
    assert!(record::open(shared, &key.record_hash()).is_some());
}

#[tokio::test]
async fn prewarm_restores_shared_albums_that_memory_still_holds() {
    let rig = Rig::shared(super::support::photos()).await;
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let month = month();
    let entries = birthday("테스트", String::new());
    calendar.prewarm(month, &entries).await.expect("prewarm");
    calendar.advance_all_generations();
    let keys: Vec<String> = Theme::POOL
        .into_iter()
        .map(|theme| CalendarKey::new(month, PageKind::Birthday, theme, &entries).album_key())
        .collect();
    rig.store
        .as_ref()
        .expect("store")
        .delete(&keys)
        .await
        .expect("lose shared albums");
    assert_eq!(calendar.prewarm(month, &entries).await.expect("again"), 0);
    for theme in Theme::POOL {
        assert!(
            stored(&rig, month, theme, &entries).await.is_some(),
            "{theme:?}"
        );
    }
    assert_eq!(fake.calls(), Theme::POOL.len());
}

#[tokio::test]
async fn prewarm_replaces_a_shared_album_that_does_not_match_memory() {
    let rig = Rig::shared(super::support::photos()).await;
    let fake = Arc::new(FakeCalendar::default());
    let calendar = rig.calendar(fake.clone());
    let month = month();
    let entries = birthday("테스트", String::new());
    calendar.prewarm(month, &entries).await.expect("prewarm");
    let key = CalendarKey::new(month, PageKind::Birthday, THEME, &entries);
    let stale = record::encode(&[7; 32], &super::support::png16()).expect("stale record");
    rig.store
        .as_ref()
        .expect("store")
        .set_bytes(&key.album_key(), &stale, Duration::from_secs(600))
        .await
        .expect("plant a stale album");
    assert_eq!(calendar.prewarm(month, &entries).await.expect("again"), 0);
    let shared = stored(&rig, month, THEME, &entries)
        .await
        .expect("shared album");
    assert!(record::open(shared, &key.record_hash()).is_some());
    assert_eq!(fake.calls(), Theme::POOL.len());
}

fn photo_once_healthy(healthy: &AtomicBool) -> Reply {
    if healthy.load(Ordering::SeqCst) {
        Reply::Png
    } else {
        Reply::Body("text/plain", b"not an image".to_vec())
    }
}

#[tokio::test]
async fn prewarm_shares_an_album_held_in_memory_only_once_its_photos_load() {
    let healthy = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&healthy);
    let route: Route = Arc::new(move |_: &str| photo_once_healthy(&flag));
    let server = PhotoServer::start(route).await;
    let rig = Rig::shared(server.photos()).await;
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
    assert_eq!(fake.calls(), 1);
    assert_eq!(
        calendar.prewarm(month, &entries).await.expect("degraded"),
        0
    );
    assert!(stored(&rig, month, THEME, &entries).await.is_none());
    healthy.store(true, Ordering::SeqCst);
    assert_eq!(
        calendar.prewarm(month, &entries).await.expect("healthy"),
        Theme::POOL.len()
    );
    let key = CalendarKey::new(month, PageKind::Birthday, THEME, &entries);
    let shared = stored(&rig, month, THEME, &entries)
        .await
        .expect("shared album");
    assert!(record::open(shared, &key.record_hash()).is_some());
    assert_eq!(fake.calls(), 1 + Theme::POOL.len());
}

#[tokio::test]
async fn prewarm_skips_a_month_whose_photo_fails() {
    let server = PhotoServer::start(always(Reply::Status(503))).await;
    let rig = Rig::shared(server.photos()).await;
    let fake = Arc::new(FakeCalendar::default());
    let month = month();
    let entries = birthday("실패", server.url("/fail-avatar=s88-c"));
    assert_eq!(
        rig.calendar(fake.clone())
            .prewarm(month, &entries)
            .await
            .expect("prewarm"),
        0
    );
    assert_eq!((server.traffic.requests(), fake.calls()), (1, 0));
    assert!(stored(&rig, month, THEME, &entries).await.is_none());
}

#[tokio::test]
async fn prewarm_and_a_request_share_their_renders() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let rig = Rig::shared(server.photos()).await;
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
async fn lookups_are_counted_per_path_and_tier() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let rig = Rig::shared(server.photos()).await;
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
    let count = |tier, path, result| {
        rig.metrics
            .lookups((CacheName::Calendar, tier, path, result))
    };
    assert_eq!(
        count(Tier::Memory, Path::Prewarm, Lookup::Miss),
        pool as u64
    );
    assert_eq!(
        count(Tier::Shared, Path::Prewarm, Lookup::Miss),
        pool as u64
    );
    assert_eq!(count(Tier::Memory, Path::Prewarm, Lookup::Hit), pool as u64);
    assert_eq!(count(Tier::Memory, Path::Request, Lookup::Hit), 1);
    assert_eq!(count(Tier::Memory, Path::Request, Lookup::Miss), 1);
    assert_eq!(count(Tier::Shared, Path::Request, Lookup::Miss), 1);
}

#[tokio::test]
async fn a_shared_store_error_reads_as_a_miss() {
    let rig = Rig::shared(super::support::photos()).await;
    let fake = Arc::new(FakeCalendar::default());
    let month = month();
    let entries = birthday("페코라", String::new());
    let key = CalendarKey::new(month, PageKind::Birthday, THEME, &entries).album_key();
    let seeding = Valkey::connect(&testvalkey::config(6))
        .await
        .expect("seeding valkey");
    let field = [("wrong".to_owned(), "type".to_owned())];
    seeding
        .hash_merge(&key, &field, Duration::from_secs(60))
        .await
        .expect("hash");
    let pages = rig
        .calendar(fake.clone())
        .render_with_theme(month, THEME, &entries)
        .await;
    assert_eq!(pages.expect("render").len(), 1);
    assert_eq!(fake.calls(), 1);
}

#[tokio::test]
async fn concurrent_writers_of_one_month_never_serve_another_hash() {
    let store = super::support::valkey().await;
    let shared = Arc::new(SharedCache::new(
        Some(store),
        Duration::from_secs(60),
        "test",
    ));
    let month = month();
    let image = Bytes::from(super::support::png16());
    let tasks: Vec<_> = ["페코라", "미코"]
        .into_iter()
        .map(|name| {
            let key = CalendarKey::new(
                month,
                PageKind::Birthday,
                THEME,
                &birthday(name, String::new()),
            );
            let (shared, image) = (Arc::clone(&shared), image.clone());
            tokio::spawn(async move { write_and_read(&shared, &key, &image).await })
        })
        .collect();
    for task in tasks {
        task.await.expect("join");
    }
}

async fn write_and_read(shared: &SharedCache, key: &CalendarKey, image: &Bytes) {
    let encoded = record::encode(&key.record_hash(), image).expect("record");
    for _ in 0..40 {
        shared.write(&key.album_key(), &encoded).await;
        let read = shared.read(&key.album_key()).await;
        if let Some(album) = read.and_then(|r| record::open(r, &key.record_hash())) {
            assert_eq!(&album, image);
        }
    }
}

#[tokio::test]
async fn the_real_renderer_draws_one_png_page() {
    let config = CalendarConfig {
        store: None,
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
