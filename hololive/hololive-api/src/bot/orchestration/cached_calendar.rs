use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_shared::contracts::alarm::CelebrationKind;
use hololive_shared::member::{self, Aliases, CalendarEntry, Member};
use hololive_shared::panicguard;
use hololive_shared::privacylog;
use hololive_shared::valkey::{Error as ValkeyError, Valkey};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use time::format_description::well_known::Rfc3339;
use time::{Date, Month, OffsetDateTime};
use tokio::sync::{Mutex as AsyncMutex, watch};

use crate::bot::handlers::CelebrationFinder;

pub const CALENDAR_ENTRY_CACHE_VERSION: i32 = 1;
pub const CALENDAR_ENTRY_CACHE_MAX_BYTES: usize = 2 << 20;
const CALENDAR_LOAD_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_IDLE_KEY_STATES: usize = 256;

pub trait CalendarCacheStore: Send + Sync {
    fn get_bytes(
        &self,
        key: &str,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, ValkeyError>> + Send;

    fn set_bytes(
        &self,
        key: &str,
        value: &[u8],
        ttl: Duration,
    ) -> impl Future<Output = Result<(), ValkeyError>> + Send;
}

impl CalendarCacheStore for Valkey {
    fn get_bytes(
        &self,
        key: &str,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, ValkeyError>> + Send {
        Self::get_bytes(self, key)
    }

    fn set_bytes(
        &self,
        key: &str,
        value: &[u8],
        ttl: Duration,
    ) -> impl Future<Output = Result<(), ValkeyError>> + Send {
        Self::set_bytes(self, key, value, ttl)
    }
}

type FlightOutcome = Result<Arc<Vec<CalendarEntry>>, Arc<member::Error>>;
struct ActiveFlight {
    id: u64,
    rx: watch::Receiver<Option<FlightOutcome>>,
}

struct KeyState {
    generation: u64,
    active: Option<ActiveFlight>,
    write_lock: Arc<AsyncMutex<()>>,
}

impl KeyState {
    fn new() -> Self {
        Self {
            generation: 0,
            active: None,
            write_lock: Arc::new(AsyncMutex::new(())),
        }
    }

    fn is_idle(&self) -> bool {
        self.active.is_none() && Arc::strong_count(&self.write_lock) == 1
    }
}

#[derive(Default)]
struct FlightsState {
    next_id: u64,
    keys: HashMap<String, KeyState>,
}

impl FlightsState {
    fn key_mut(&mut self, key: &str) -> &mut KeyState {
        if self.keys.len() >= MAX_IDLE_KEY_STATES {
            self.keys
                .retain(|existing, state| existing == key || !state.is_idle());
        }
        self.keys
            .entry(key.to_owned())
            .or_insert_with(KeyState::new)
    }
}

type FlightMap = Arc<Mutex<FlightsState>>;

struct FlightJob {
    id: u64,
    generation: u64,
    write_lock: Arc<AsyncMutex<()>>,
    key: String,
    month: u8,
    reference_year: i32,
    tx: watch::Sender<Option<FlightOutcome>>,
}

struct FlightGuard {
    id: u64,
    key: String,
    flights: FlightMap,
    tx: watch::Sender<Option<FlightOutcome>>,
    completed: bool,
}

impl FlightGuard {
    fn complete(mut self, outcome: FlightOutcome) {
        self.completed = true;
        self.remove_entry();
        self.tx.send_replace(Some(outcome));
    }

    fn remove_entry(&self) {
        let mut state = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(key_state) = state.keys.get_mut(&self.key)
            && key_state
                .active
                .as_ref()
                .is_some_and(|flight| flight.id == self.id)
        {
            key_state.active = None;
        }
    }
}

impl Drop for FlightGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.remove_entry();
            self.tx
                .send_replace(Some(Err(Arc::new(member::Error::Cancelled))));
        }
    }
}

pub struct CachedCelebrationFinder<F, C> {
    base: Arc<F>,
    store: Arc<C>,
    ttl: Duration,
    load_timeout: Duration,
    flights: FlightMap,
}

impl<F, C> Clone for CachedCelebrationFinder<F, C> {
    fn clone(&self) -> Self {
        Self {
            base: Arc::clone(&self.base),
            store: Arc::clone(&self.store),
            ttl: self.ttl,
            load_timeout: self.load_timeout,
            flights: Arc::clone(&self.flights),
        }
    }
}

impl<F, C> CachedCelebrationFinder<F, C>
where
    F: CelebrationFinder + 'static,
    C: CalendarCacheStore + 'static,
{
    pub fn new(base: Arc<F>, store: Arc<C>, ttl: Duration) -> Self {
        Self {
            base,
            store,
            ttl,
            load_timeout: CALENDAR_LOAD_TIMEOUT,
            flights: Arc::new(Mutex::new(FlightsState::default())),
        }
    }

    #[cfg(test)]
    #[must_use]
    pub const fn with_load_timeout(mut self, timeout: Duration) -> Self {
        self.load_timeout = timeout;
        self
    }

    pub async fn celebrations_in_month_cached(
        &self,
        month: u8,
        reference_year: i32,
    ) -> Result<Vec<CalendarEntry>, member::Error> {
        if self.ttl.is_zero() {
            return self.base.celebrations_in_month(month, reference_year).await;
        }
        let key = calendar_entries_cache_key(month, reference_year);
        if let Some(entries) = read_snapshot(self.store.as_ref(), &key).await {
            return Ok(entries);
        }
        let mut rx = self.join_or_spawn_flight(&key, month, reference_year);
        let outcome = rx
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|value| value.clone())
            .unwrap_or_else(|| Err(Arc::new(member::Error::Cancelled)));
        outcome
            .map(|entries| (*entries).clone())
            .map_err(share_member_error)
    }

    pub async fn refresh_celebrations_in_month(
        &self,
        month: u8,
        reference_year: i32,
    ) -> Result<Vec<CalendarEntry>, member::Error> {
        let key = calendar_entries_cache_key(month, reference_year);
        let (refresh_gen, write_lock) = self.advance_generation(&key);
        let entries = tokio::time::timeout(
            self.load_timeout,
            self.base.celebrations_in_month(month, reference_year),
        )
        .await
        .map_err(|_| member::Error::Timeout)??;
        if !self.ttl.is_zero() {
            let guard = WriteGuard {
                flights: &self.flights,
                write_lock: &write_lock,
                generation: refresh_gen,
                ttl: self.ttl,
            };
            write_snapshot_if_current(self.store.as_ref(), &key, guard, &entries).await;
        }
        Ok(entries)
    }

    fn advance_generation(&self, key: &str) -> (u64, Arc<AsyncMutex<()>>) {
        let mut flights = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
        let key_state = flights.key_mut(key);
        key_state.generation += 1;
        key_state.active = None;
        (key_state.generation, Arc::clone(&key_state.write_lock))
    }

    fn join_or_spawn_flight(
        &self,
        key: &str,
        month: u8,
        reference_year: i32,
    ) -> watch::Receiver<Option<FlightOutcome>> {
        let mut flights = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(flight) = flights.keys.get(key).and_then(|s| s.active.as_ref()) {
            return flight.rx.clone();
        }
        flights.next_id += 1;
        let id = flights.next_id;
        let (tx, rx) = watch::channel(None);
        let key_state = flights.key_mut(key);
        let generation = key_state.generation;
        let write_lock = Arc::clone(&key_state.write_lock);
        key_state.active = Some(ActiveFlight { id, rx: rx.clone() });
        drop(flights);
        self.spawn_flight(FlightJob {
            id,
            generation,
            write_lock,
            key: key.to_owned(),
            month,
            reference_year,
            tx,
        });
        rx
    }

    fn spawn_flight(&self, job: FlightJob) {
        let base = Arc::clone(&self.base);
        let store = Arc::clone(&self.store);
        let flights = Arc::clone(&self.flights);
        let ttl = self.ttl;
        let load_timeout = self.load_timeout;
        tokio::spawn(async move {
            let guard = FlightGuard {
                id: job.id,
                key: job.key.clone(),
                flights: Arc::clone(&flights),
                tx: job.tx,
                completed: false,
            };
            let fetch = CalendarFetch {
                key: &job.key,
                month: job.month,
                year: job.reference_year,
                load_timeout,
                write: WriteGuard {
                    flights: &flights,
                    write_lock: &job.write_lock,
                    generation: job.generation,
                    ttl,
                },
            };
            let result = panicguard::guard(
                "calendar-entry-cache",
                load_entries_snapshot(base.as_ref(), store.as_ref(), fetch),
            )
            .await;
            let outcome = match result {
                Ok(Ok(entries)) => Ok(Arc::new(entries)),
                Ok(Err(error)) => Err(Arc::new(error)),
                Err(panicked) => Err(Arc::new(member::Error::Panicked(panicked.to_string()))),
            };
            guard.complete(outcome);
        });
    }
}

impl<F, C> CelebrationFinder for CachedCelebrationFinder<F, C>
where
    F: CelebrationFinder + 'static,
    C: CalendarCacheStore + 'static,
{
    fn celebrations_in_month(
        &self,
        month: u8,
        year: i32,
    ) -> impl Future<Output = Result<Vec<CalendarEntry>, member::Error>> + Send {
        self.celebrations_in_month_cached(month, year)
    }
}

pub fn calendar_entries_cache_key(month: u8, reference_year: i32) -> String {
    format!("bot:calendar:entries:v{CALENDAR_ENTRY_CACHE_VERSION}:{reference_year:04}-{month:02}")
}

#[derive(Clone, Copy)]
struct WriteGuard<'a> {
    flights: &'a FlightMap,
    write_lock: &'a Arc<AsyncMutex<()>>,
    generation: u64,
    ttl: Duration,
}

#[derive(Clone, Copy)]
struct CalendarFetch<'a> {
    key: &'a str,
    month: u8,
    year: i32,
    load_timeout: Duration,
    write: WriteGuard<'a>,
}

async fn load_entries_snapshot<F: CelebrationFinder, C: CalendarCacheStore>(
    base: &F,
    store: &C,
    fetch: CalendarFetch<'_>,
) -> Result<Vec<CalendarEntry>, member::Error> {
    if let Some(entries) = read_snapshot(store, fetch.key).await {
        return Ok(entries);
    }
    let entries = tokio::time::timeout(
        fetch.load_timeout,
        base.celebrations_in_month(fetch.month, fetch.year),
    )
    .await
    .map_err(|_| member::Error::Timeout)??;
    write_snapshot_if_current(store, fetch.key, fetch.write, &entries).await;
    Ok(entries)
}

async fn write_snapshot_if_current<C: CalendarCacheStore>(
    store: &C,
    key: &str,
    guard: WriteGuard<'_>,
    entries: &[CalendarEntry],
) {
    let _write_guard = guard.write_lock.lock().await;
    let current = {
        let state = guard.flights.lock().unwrap_or_else(PoisonError::into_inner);
        state.keys.get(key).map_or(0, |k| k.generation)
    };
    if current != guard.generation {
        return;
    }
    write_snapshot(store, key, guard.ttl, entries).await;
}

async fn read_snapshot<C: CalendarCacheStore>(store: &C, key: &str) -> Option<Vec<CalendarEntry>> {
    let data = match store.get_bytes(key).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return None,
        Err(error) => {
            log_cache_failure("read", key, &error);
            return None;
        }
    };
    if data.is_empty() || data.len() > CALENDAR_ENTRY_CACHE_MAX_BYTES {
        return None;
    }
    let snapshot: SnapshotDto = serde_json::from_slice(&data).ok()?;
    if snapshot.version != CALENDAR_ENTRY_CACHE_VERSION {
        return None;
    }
    Some(
        snapshot
            .entries
            .into_iter()
            .map(EntryDto::into_domain)
            .collect(),
    )
}

async fn write_snapshot<C: CalendarCacheStore>(
    store: &C,
    key: &str,
    ttl: Duration,
    entries: &[CalendarEntry],
) {
    let snapshot = SnapshotDto {
        version: CALENDAR_ENTRY_CACHE_VERSION,
        entries: entries.iter().map(EntryDto::from_domain).collect(),
    };
    let Ok(encoded) = serde_json::to_vec(&snapshot) else {
        return;
    };
    if encoded.len() > CALENDAR_ENTRY_CACHE_MAX_BYTES {
        return;
    }
    if let Err(error) = store.set_bytes(key, &encoded, ttl).await {
        log_cache_failure("write", key, &error);
    }
}

fn log_cache_failure(operation: &str, key: &str, error: &ValkeyError) {
    tracing::warn!(
        operation,
        cache_key = %privacylog::pseudonym(key),
        error = %error,
        "calendar_entry_cache_failed"
    );
}

fn share_member_error(error: Arc<member::Error>) -> member::Error {
    match error.as_ref() {
        member::Error::Timeout => member::Error::Timeout,
        member::Error::Cancelled => member::Error::Cancelled,
        member::Error::Panicked(message) => member::Error::Panicked(message.clone()),
        _ => member::Error::Shared(error),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotDto {
    version: i32,
    #[serde(default, deserialize_with = "deserialize_nullable_vec")]
    entries: Vec<EntryDto>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryDto {
    kind: KindDto,
    member: Option<MemberDto>,
    #[serde(default)]
    day: i32,
    #[serde(default)]
    ordinal: i32,
}

impl EntryDto {
    fn from_domain(entry: &CalendarEntry) -> Self {
        Self {
            kind: KindDto::from_domain(entry.kind),
            member: Some(MemberDto::from_domain(&entry.member)),
            day: entry.day,
            ordinal: entry.ordinal,
        }
    }

    fn into_domain(self) -> CalendarEntry {
        CalendarEntry {
            kind: self.kind.into_domain(),
            member: self
                .member
                .map_or_else(Member::default, MemberDto::into_domain),
            day: self.day,
            ordinal: self.ordinal,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum KindDto {
    Birthday,
    Anniversary,
}

impl KindDto {
    const fn from_domain(kind: CelebrationKind) -> Self {
        match kind {
            CelebrationKind::Birthday => Self::Birthday,
            CelebrationKind::Anniversary => Self::Anniversary,
        }
    }

    const fn into_domain(self) -> CelebrationKind {
        match self {
            Self::Birthday => CelebrationKind::Birthday,
            Self::Anniversary => CelebrationKind::Anniversary,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MemberDto {
    #[serde(default)]
    id: i32,
    #[serde(default)]
    channel_id: String,
    #[serde(default)]
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    aliases: Option<AliasesDto>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name_ja: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name_ko: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    short_korean_name: String,
    #[serde(default)]
    is_graduated: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    photo: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_nullable_vec"
    )]
    units: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    official_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    org: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    suborg: String,
    #[serde(
        rename = "sync_source",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    sync_source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    chzzk_channel_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    twitch_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    birthday: Option<Rfc3339Date>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    debut_date: Option<Rfc3339Date>,
}

struct Rfc3339Date(Date);

impl Serialize for Rfc3339Date {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!(
            "{:04}-{:02}-{:02}T00:00:00Z",
            self.0.year(),
            u8::from(self.0.month()),
            self.0.day()
        ))
    }
}

impl<'de> Deserialize<'de> for Rfc3339Date {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        let trimmed = raw.trim();
        if let Ok(dt) = OffsetDateTime::parse(trimmed, &Rfc3339) {
            return Ok(Self(dt.date()));
        }
        parse_plain_date(trimmed)
            .map(Self)
            .ok_or_else(|| D::Error::custom(format!("invalid date {trimmed:?}")))
    }
}

impl MemberDto {
    fn from_domain(member: &Member) -> Self {
        let aliases = if member.aliases.ko.is_empty() && member.aliases.ja.is_empty() {
            None
        } else {
            Some(AliasesDto {
                ko: member.aliases.ko.clone(),
                ja: member.aliases.ja.clone(),
            })
        };
        Self {
            id: member.id,
            channel_id: member.channel_id.clone(),
            name: member.name.clone(),
            aliases,
            name_ja: member.name_ja.clone(),
            name_ko: member.name_ko.clone(),
            short_korean_name: member.short_korean_name.clone(),
            is_graduated: member.is_graduated,
            photo: member.photo.clone(),
            units: member.units.clone(),
            official_url: member.official_url.clone(),
            org: member.org.clone(),
            suborg: member.suborg.clone(),
            sync_source: member.sync_source.clone(),
            chzzk_channel_id: member.chzzk_channel_id.clone(),
            twitch_user_id: member.twitch_user_id.clone(),
            birthday: member.birthday.map(Rfc3339Date),
            debut_date: member.debut_date.map(Rfc3339Date),
        }
    }

    fn into_domain(self) -> Member {
        Member {
            id: self.id,
            channel_id: self.channel_id,
            name: self.name,
            name_ja: self.name_ja,
            name_ko: self.name_ko,
            short_korean_name: self.short_korean_name,
            aliases: self
                .aliases
                .map_or_else(Aliases::default, |aliases| Aliases {
                    ko: aliases.ko,
                    ja: aliases.ja,
                }),
            is_graduated: self.is_graduated,
            photo: self.photo,
            units: self.units,
            official_url: self.official_url,
            org: self.org,
            suborg: self.suborg,
            sync_source: self.sync_source,
            chzzk_channel_id: self.chzzk_channel_id,
            twitch_user_id: self.twitch_user_id,
            birthday: self.birthday.map(|d| d.0),
            debut_date: self.debut_date.map(|d| d.0),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AliasesDto {
    #[serde(default, deserialize_with = "deserialize_nullable_vec")]
    ko: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_nullable_vec")]
    ja: Vec<String>,
}

fn deserialize_nullable_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

fn parse_plain_date(raw: &str) -> Option<Date> {
    let mut parts = raw.split('-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month_num: u8 = parts.next()?.parse().ok()?;
    let day: u8 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let month = Month::try_from(month_num).ok()?;
    Date::from_calendar_date(year, month, day).ok()
}
