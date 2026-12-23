use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_bot_commands::handlers::CelebrationFinder;
use hololive_model::contracts::alarm::CelebrationKind;
use hololive_store::member::{self, Aliases, CalendarEntry, Member};
use hololive_valkey::testvalkey;
use hololive_valkey::{Error as ValkeyError, Valkey};
use time::macros::date;
use tokio::sync::Notify;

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
async fn cached_calendar_decodes_a_stored_snapshot_and_rejects_unknown_fields() {
    let key = calendar_entries_cache_key(1, 2026);
    assert_eq!(
        key,
        format!("bot:calendar:entries:v{CALENDAR_ENTRY_CACHE_VERSION}:2026-01")
    );
    let stored = r#"{"version":2,"entries":[{"kind":"anniversary","member":{"id":3,"channelId":"UC-3","name":"Suisei","aliases":{"ko":["스이세이"]},"isGraduated":false,"debutDate":"2018-03-22"},"day":22,"ordinal":8}]}"#.as_bytes();
    let store = Arc::new(MemoryCache::default());
    store
        .map
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key.clone(), stored.to_vec());
    let base = Arc::new(StubFinder::ok(Vec::new()));
    let finder = CachedCelebrationFinder::new(
        Arc::clone(&base),
        Arc::clone(&store),
        Duration::from_hours(1),
    );

    let loaded = finder
        .celebrations_in_month(1, 2026)
        .await
        .expect("from stored snapshot");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].kind, CelebrationKind::Anniversary);
    assert_eq!(loaded[0].member.debut_date, Some(date!(2018 - 03 - 22)));
    assert_eq!(base.calls.load(Ordering::SeqCst), 0);

    let unknown_field = br#"{"version":2,"extra":true,"entries":[]}"#;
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
        Valkey::connect(&testvalkey::service(testvalkey::Service::Api, 5))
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
    let alias_err = serde_json::from_str::<Aliases>("{bad").expect_err("json error");
    let base = Arc::new(ScriptedFinder {
        calls: AtomicUsize::new(0),
        outcomes: Mutex::new(VecDeque::from([
            Ok(vec![sample_entry()]),
            Err(member::Error::Aliases(alias_err)),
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
    assert!(matches!(err.root(), member::Error::Aliases(_)), "{err}");
    assert!(!err.is_retryable());
    let source = std::error::Error::source(&err).expect("source chain preserved");
    assert!(source.to_string().contains("aliases"), "{source}");
    let recovered = finder
        .celebrations_in_month(7, 2026)
        .await
        .expect("subsequent flight succeeds");
    assert_eq!(recovered, vec![sample_entry()]);
}

type SlottedOutcome = Mutex<Option<Result<Vec<CalendarEntry>, member::Error>>>;

struct GateFinder {
    started: Arc<Notify>,
    release: Arc<Notify>,
    slow_result: SlottedOutcome,
    fast_result: SlottedOutcome,
    calls: AtomicUsize,
}

impl CelebrationFinder for GateFinder {
    async fn celebrations_in_month(
        &self,
        _month: u8,
        _year: i32,
    ) -> Result<Vec<CalendarEntry>, member::Error> {
        let idx = self.calls.fetch_add(1, Ordering::SeqCst);
        if idx == 0 {
            self.started.notify_one();
            self.release.notified().await;
            return self
                .slow_result
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
                .expect("slow result");
        }
        self.fast_result
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .expect("fast result")
    }
}

fn entry_for(id: i32, name: &str) -> CalendarEntry {
    let mut entry = sample_entry();
    entry.member.id = id;
    entry.member.name = name.to_owned();
    entry
}

#[tokio::test]
async fn stale_inflight_lookup_does_not_overwrite_newer_refresh() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let v1 = vec![entry_for(1, "OldInFlight")];
    let v2 = vec![entry_for(2, "FreshRefresh")];
    let base = Arc::new(GateFinder {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        slow_result: Mutex::new(Some(Ok(v1))),
        fast_result: Mutex::new(Some(Ok(v2.clone()))),
        calls: AtomicUsize::new(0),
    });
    let store = Arc::new(MemoryCache::default());
    let finder = CachedCelebrationFinder::new(base, Arc::clone(&store), Duration::from_hours(1));

    let reader_finder = finder.clone();
    let reader = tokio::spawn(async move { reader_finder.celebrations_in_month(8, 2026).await });
    started.notified().await;

    let refreshed = finder
        .refresh_celebrations_in_month(8, 2026)
        .await
        .expect("refresh succeeds");
    assert_eq!(refreshed, v2);

    release.notify_one();
    let _ = reader.await.expect("reader finishes");
    let cached = finder
        .celebrations_in_month(8, 2026)
        .await
        .expect("cache read");
    assert_eq!(cached, v2);
}

#[tokio::test]
async fn stale_concurrent_refresh_does_not_overwrite_newer_refresh() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let v1 = vec![entry_for(1, "StaleRefresh")];
    let v2 = vec![entry_for(2, "NewerRefresh")];
    let base = Arc::new(GateFinder {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        slow_result: Mutex::new(Some(Ok(v1))),
        fast_result: Mutex::new(Some(Ok(v2.clone()))),
        calls: AtomicUsize::new(0),
    });
    let store = Arc::new(MemoryCache::default());
    let finder = CachedCelebrationFinder::new(base, Arc::clone(&store), Duration::from_hours(1));

    let slow_finder = finder.clone();
    let slow_task =
        tokio::spawn(async move { slow_finder.refresh_celebrations_in_month(9, 2026).await });
    started.notified().await;

    let fast = finder
        .refresh_celebrations_in_month(9, 2026)
        .await
        .expect("newer refresh");
    assert_eq!(fast, v2);

    release.notify_one();
    let _ = slow_task.await.expect("slow refresh finishes");
    let cached = finder
        .celebrations_in_month(9, 2026)
        .await
        .expect("cache keeps newer refresh");
    assert_eq!(cached, v2);
}

#[tokio::test]
async fn a_miss_after_a_refresh_does_not_join_the_older_inflight_lookup() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let old = vec![entry_for(1, "OldInFlight")];
    let refreshed = vec![entry_for(2, "FreshRefresh")];
    let reloaded = vec![entry_for(3, "NewMiss")];
    let base = Arc::new(ScriptedFinder {
        calls: AtomicUsize::new(0),
        outcomes: Mutex::new(VecDeque::from([
            Ok(refreshed.clone()),
            Ok(reloaded.clone()),
            Ok(old.clone()),
        ])),
        started: Arc::clone(&started),
        release: Arc::clone(&release),
    });
    let snapshotless = Arc::new(MemoryCache {
        fail_writes: true,
        ..MemoryCache::default()
    });
    let finder =
        CachedCelebrationFinder::new(Arc::clone(&base), snapshotless, Duration::from_hours(1));

    let old_finder = finder.clone();
    let old_miss = tokio::spawn(async move { old_finder.celebrations_in_month(8, 2026).await });
    started.notified().await;

    assert_eq!(
        finder
            .refresh_celebrations_in_month(8, 2026)
            .await
            .expect("refresh succeeds"),
        refreshed
    );
    assert_eq!(
        finder
            .celebrations_in_month(8, 2026)
            .await
            .expect("new miss loads"),
        reloaded
    );
    assert_eq!(base.calls.load(Ordering::SeqCst), 3);

    release.notify_one();
    assert_eq!(
        old_miss
            .await
            .expect("old miss finishes")
            .expect("old entries"),
        old
    );
}

#[tokio::test]
async fn a_load_dropped_with_its_runtime_reports_cancelled_to_joined_waiters() {
    let started = Arc::new(Notify::new());
    let base = Arc::new(ScriptedFinder {
        calls: AtomicUsize::new(0),
        outcomes: Mutex::new(VecDeque::new()),
        started: Arc::clone(&started),
        release: Arc::new(Notify::new()),
    });
    let finder = CachedCelebrationFinder::new(
        base,
        Arc::new(MemoryCache::default()),
        Duration::from_hours(1),
    );
    let loading_runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .expect("loading runtime");
    let loading_finder = finder.clone();
    let _loading =
        loading_runtime.spawn(async move { loading_finder.celebrations_in_month(6, 2026).await });
    started.notified().await;

    let joined = tokio::spawn(async move { finder.celebrations_in_month(6, 2026).await });
    tokio::task::yield_now().await;
    loading_runtime.shutdown_background();

    let outcome = joined.await.expect("joined waiter finishes");
    assert!(
        matches!(outcome, Err(member::Error::Cancelled)),
        "{outcome:?}"
    );
}

struct ModeFinder {
    mode: &'static str,
}

impl CelebrationFinder for ModeFinder {
    async fn celebrations_in_month(
        &self,
        _month: u8,
        _year: i32,
    ) -> Result<Vec<CalendarEntry>, member::Error> {
        match self.mode {
            "timeout" => {
                tokio::time::sleep(Duration::from_millis(80)).await;
                Ok(Vec::new())
            }
            "panic" => panic!("calendar finder exploded"),
            _ => Err(member::Error::NotFound(9)),
        }
    }
}

#[tokio::test]
async fn a_refresh_is_bounded_by_the_load_timeout() {
    let finder = CachedCelebrationFinder::new(
        Arc::new(ModeFinder { mode: "timeout" }),
        Arc::new(MemoryCache::default()),
        Duration::from_hours(1),
    )
    .with_load_timeout(Duration::from_millis(15));
    let refreshed = finder.refresh_celebrations_in_month(10, 2026).await;
    assert!(
        matches!(refreshed, Err(member::Error::Timeout)),
        "{refreshed:?}"
    );
}

#[tokio::test]
async fn singleflight_preserves_timeout_panic_and_shared_error_chain() {
    let store = Arc::new(MemoryCache::default());
    let timeout_finder = CachedCelebrationFinder::new(
        Arc::new(ModeFinder { mode: "timeout" }),
        Arc::clone(&store),
        Duration::from_hours(1),
    )
    .with_load_timeout(Duration::from_millis(15));
    let timeout_err = timeout_finder
        .celebrations_in_month(10, 2026)
        .await
        .expect_err("timeout error");
    assert!(matches!(timeout_err, member::Error::Timeout));
    assert!(timeout_err.is_retryable());

    let panic_finder = CachedCelebrationFinder::new(
        Arc::new(ModeFinder { mode: "panic" }),
        Arc::clone(&store),
        Duration::from_hours(1),
    );
    let panic_err = panic_finder
        .celebrations_in_month(11, 2026)
        .await
        .expect_err("panic error");
    assert!(matches!(panic_err, member::Error::Panicked(ref msg) if msg.contains("exploded")));
    assert!(!panic_err.is_retryable());

    let not_found_finder = CachedCelebrationFinder::new(
        Arc::new(ModeFinder { mode: "not_found" }),
        store,
        Duration::from_hours(1),
    );
    let shared_err = not_found_finder
        .celebrations_in_month(12, 2026)
        .await
        .expect_err("not found error");
    assert!(matches!(shared_err.root(), member::Error::NotFound(9)));
    assert!(std::error::Error::source(&shared_err).is_some());
}
