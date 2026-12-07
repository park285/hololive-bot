use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_shared::member::{self, Aliases, CalendarEntry, CelebrationKind, Member};
use hololive_shared::testvalkey;
use hololive_shared::valkey::{Error as ValkeyError, Valkey};
use time::macros::date;
use tokio::sync::Notify;

use crate::bot::handlers::CelebrationFinder;
use crate::bot::orchestration::cached_calendar::{
    CALENDAR_ENTRY_CACHE_VERSION, CachedCelebrationFinder, CalendarCacheStore,
    calendar_entries_cache_key,
};

struct StubFinder {
    calls: AtomicUsize,
    entries: Mutex<Vec<CalendarEntry>>,
    fail: bool,
    delay: Duration,
}

impl StubFinder {
    fn ok(entries: Vec<CalendarEntry>) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            entries: Mutex::new(entries),
            fail: false,
            delay: Duration::ZERO,
        }
    }
}

impl CelebrationFinder for StubFinder {
    async fn celebrations_in_month(
        &self,
        _month: u8,
        _year: i32,
    ) -> Result<Vec<CalendarEntry>, member::Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        if self.fail {
            return Err(member::Error::NotFound(1));
        }
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }
}

type ByteCache = Mutex<HashMap<String, Vec<u8>>>;

#[derive(Default)]
struct MemoryCache {
    map: ByteCache,
    fail_reads: bool,
    fail_writes: bool,
}

impl CalendarCacheStore for MemoryCache {
    fn get_bytes(
        &self,
        key: &str,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, ValkeyError>> + Send {
        if self.fail_reads {
            return std::future::ready(Err(ValkeyError::NotReady));
        }
        std::future::ready(Ok(self
            .map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned()))
    }

    fn set_bytes(
        &self,
        key: &str,
        value: &[u8],
        _ttl: Duration,
    ) -> impl Future<Output = Result<(), ValkeyError>> + Send {
        if self.fail_writes {
            return std::future::ready(Err(ValkeyError::NotReady));
        }
        self.map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.to_owned(), value.to_vec());
        std::future::ready(Ok(()))
    }
}

fn sample_entry() -> CalendarEntry {
    CalendarEntry {
        kind: CelebrationKind::Birthday,
        member: Member {
            id: 7,
            channel_id: "UC-7".to_owned(),
            name: "Pekora".to_owned(),
            aliases: Aliases {
                ko: vec!["페코라".to_owned()],
                ja: vec!["ぺこら".to_owned()],
            },
            birthday: Some(date!(2000 - 01 - 12)),
            debut_date: Some(date!(2019 - 07 - 17)),
            sync_source: "holodex".to_owned(),
            ..Member::default()
        },
        day: 12,
        ordinal: 0,
    }
}

#[tokio::test]
async fn cached_calendar_decodes_go_wire_json_and_rejects_unknown_fields() {
    let key = calendar_entries_cache_key(1, 2026);
    assert_eq!(
        key,
        format!("bot:calendar:entries:v{CALENDAR_ENTRY_CACHE_VERSION}:2026-01")
    );
    let go_json = r#"{"version":1,"entries":[{"kind":"anniversary","member":{"id":3,"channelId":"UC-3","name":"Suisei","aliases":{"ko":["스이세이"],"ja":null},"isGraduated":false,"units":null,"debutDate":"2018-03-22T00:00:00Z"},"day":22,"ordinal":8}]}"#.as_bytes();
    let store = Arc::new(MemoryCache::default());
    store
        .map
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key.clone(), go_json.to_vec());
    let base = Arc::new(StubFinder::ok(Vec::new()));
    let finder = CachedCelebrationFinder::new(
        Arc::clone(&base),
        Arc::clone(&store),
        Duration::from_hours(1),
    );

    let loaded = finder
        .celebrations_in_month(1, 2026)
        .await
        .expect("from go json");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].kind, CelebrationKind::Anniversary);
    assert_eq!(loaded[0].member.debut_date, Some(date!(2018 - 03 - 22)));
    assert_eq!(base.calls.load(Ordering::SeqCst), 0);

    let unknown_field = br#"{"version":1,"extra":true,"entries":[]}"#;
    store
        .map
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, unknown_field.to_vec());
    let fallback = finder
        .celebrations_in_month(1, 2026)
        .await
        .expect("fallback");
    assert_eq!(fallback, []);
    assert_eq!(base.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cached_calendar_coalesces_concurrent_misses_and_survives_valkey_errors() {
    let base = Arc::new(StubFinder {
        calls: AtomicUsize::new(0),
        entries: Mutex::new(vec![sample_entry()]),
        fail: false,
        delay: Duration::from_millis(40),
    });
    let store = Arc::new(MemoryCache::default());
    let finder = CachedCelebrationFinder::new(
        Arc::clone(&base),
        Arc::clone(&store),
        Duration::from_hours(1),
    );

    let (a, b, c) = tokio::join!(
        finder.celebrations_in_month(5, 2026),
        finder.celebrations_in_month(5, 2026),
        finder.celebrations_in_month(5, 2026),
    );
    assert_eq!(a.expect("a").len(), 1);
    assert_eq!(b.expect("b").len(), 1);
    assert_eq!(c.expect("c").len(), 1);
    assert_eq!(base.calls.load(Ordering::SeqCst), 1);

    let failing_store = Arc::new(MemoryCache {
        fail_reads: true,
        fail_writes: true,
        ..MemoryCache::default()
    });
    let resilient =
        CachedCelebrationFinder::new(Arc::clone(&base), failing_store, Duration::from_hours(1));
    assert_eq!(
        resilient
            .celebrations_in_month(5, 2026)
            .await
            .expect("fallthrough")
            .len(),
        1
    );
    assert_eq!(base.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn cached_calendar_round_trips_against_live_valkey() {
    let valkey = Arc::new(
        Valkey::connect(&testvalkey::config(5))
            .await
            .expect("valkey"),
    );
    let base = Arc::new(StubFinder::ok(vec![sample_entry()]));
    let year = 9000 + i32::from(rand_year_offset());
    let finder = CachedCelebrationFinder::new(Arc::clone(&base), valkey, Duration::from_secs(30));

    let first = finder.celebrations_in_month(2, year).await.expect("first");
    assert_eq!(first, vec![sample_entry()]);
    let second = finder.celebrations_in_month(2, year).await.expect("cached");
    assert_eq!(second, vec![sample_entry()]);
    assert_eq!(base.calls.load(Ordering::SeqCst), 1);
}

fn rand_year_offset() -> u8 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    u8::try_from(nanos % 200).unwrap_or(1)
}

type ScriptedQueue = Mutex<VecDeque<Result<Vec<CalendarEntry>, member::Error>>>;

struct ScriptedFinder {
    calls: AtomicUsize,
    outcomes: ScriptedQueue,
    started: Arc<Notify>,
    release: Arc<Notify>,
}

impl CelebrationFinder for ScriptedFinder {
    async fn celebrations_in_month(
        &self,
        _month: u8,
        _year: i32,
    ) -> Result<Vec<CalendarEntry>, member::Error> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            self.started.notify_one();
            self.release.notified().await;
        }
        self.outcomes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .expect("queued calendar outcome")
    }
}

#[tokio::test]
async fn cached_calendar_preserves_reentry_after_waiter_cancel_and_error_display() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let base = Arc::new(ScriptedFinder {
        calls: AtomicUsize::new(0),
        outcomes: Mutex::new(VecDeque::from([
            Ok(vec![sample_entry()]),
            Err(member::Error::CalendarLookup(
                "upstream timeout: detail".to_owned(),
            )),
            Ok(vec![sample_entry()]),
        ])),
        started: Arc::clone(&started),
        release: Arc::clone(&release),
    });
    let store = Arc::new(MemoryCache::default());
    let finder = CachedCelebrationFinder::new(Arc::clone(&base), store, Duration::from_hours(1));

    let waiter_finder = finder.clone();
    let waiter = tokio::spawn(async move { waiter_finder.celebrations_in_month(6, 2026).await });
    started.notified().await;
    waiter.abort();
    let _ = waiter.await;

    let joined_finder = finder.clone();
    let joined = tokio::spawn(async move { joined_finder.celebrations_in_month(6, 2026).await });
    tokio::task::yield_now().await;
    release.notify_one();
    assert_eq!(
        joined.await.expect("join").expect("entries"),
        vec![sample_entry()]
    );
    assert_eq!(base.calls.load(Ordering::SeqCst), 1);

    let err = finder
        .celebrations_in_month(7, 2026)
        .await
        .expect_err("error propagates");
    assert!(
        err.to_string().contains("upstream timeout: detail"),
        "{err}"
    );
    let recovered = finder
        .celebrations_in_month(7, 2026)
        .await
        .expect("subsequent flight succeeds");
    assert_eq!(recovered, vec![sample_entry()]);
}
