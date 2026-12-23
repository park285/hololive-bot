use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use cache::flight::{FlightError, FlightOptions, SingleFlight};
use cache::generation::{Commit, Generations};
use hololive_bot_commands::handlers::CelebrationFinder;
use hololive_model::contracts::alarm::CelebrationKind;
use hololive_shared::panicguard;
use hololive_shared::privacylog;
use hololive_store::member::{self, Aliases, CalendarEntry, Member};
use hololive_valkey::{Error as ValkeyError, Valkey};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use time::{Date, Month};

pub const CALENDAR_ENTRY_CACHE_VERSION: i32 = 2;
pub const CALENDAR_ENTRY_CACHE_MAX_BYTES: usize = 2 << 20;
const CALENDAR_LOAD_TIMEOUT: Duration = Duration::from_secs(10);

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

type LoadOutcome = Result<Arc<Vec<CalendarEntry>>, Arc<member::Error>>;
type LoadFlights = SingleFlight<(String, u64), LoadOutcome>;

struct CalendarFetch {
    key: String,
    generation: u64,
    month: u8,
    year: i32,
}

pub struct CachedCelebrationFinder<F, C> {
    base: Arc<F>,
    store: Arc<C>,
    ttl: Duration,
    load_timeout: Duration,
    flights: Arc<LoadFlights>,
    generations: Arc<Generations<String>>,
}

impl<F, C> Clone for CachedCelebrationFinder<F, C> {
    fn clone(&self) -> Self {
        Self {
            base: Arc::clone(&self.base),
            store: Arc::clone(&self.store),
            ttl: self.ttl,
            load_timeout: self.load_timeout,
            flights: Arc::clone(&self.flights),
            generations: Arc::clone(&self.generations),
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
            flights: Arc::new(SingleFlight::new()),
            generations: Arc::new(Generations::new()),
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
        let fetch = CalendarFetch {
            generation: self.generations.current(&key),
            key,
            month,
            year: reference_year,
        };
        let flight = self
            .flights
            .run(
                (fetch.key.clone(), fetch.generation),
                FlightOptions::detach(),
                || self.clone().load_shared(fetch),
            )
            .await
            .map_err(flight_error)?;
        flight
            .value
            .map(|entries| (*entries).clone())
            .map_err(share_member_error)
    }

    pub async fn refresh_celebrations_in_month(
        &self,
        month: u8,
        reference_year: i32,
    ) -> Result<Vec<CalendarEntry>, member::Error> {
        let key = calendar_entries_cache_key(month, reference_year);
        let fetch = CalendarFetch {
            generation: self.generations.advance_scope(key.clone()),
            key,
            month,
            year: reference_year,
        };
        self.fetch_entries(&fetch).await
    }

    async fn load_shared(self, fetch: CalendarFetch) -> LoadOutcome {
        panicguard::guard("calendar-entry-cache", self.load_entries(&fetch))
            .await
            .unwrap_or_else(|panicked| Err(member::Error::Panicked(panicked.to_string())))
            .map(Arc::new)
            .map_err(Arc::new)
    }

    async fn load_entries(
        &self,
        fetch: &CalendarFetch,
    ) -> Result<Vec<CalendarEntry>, member::Error> {
        if let Some(entries) = read_snapshot(self.store.as_ref(), &fetch.key).await {
            return Ok(entries);
        }
        self.fetch_entries(fetch).await
    }

    async fn fetch_entries(
        &self,
        fetch: &CalendarFetch,
    ) -> Result<Vec<CalendarEntry>, member::Error> {
        let entries = tokio::time::timeout(
            self.load_timeout,
            self.base.celebrations_in_month(fetch.month, fetch.year),
        )
        .await
        .map_err(|_| member::Error::Timeout)??;
        if !self.ttl.is_zero() {
            let commit = Commit {
                scope: &fetch.key,
                shared_key: &fetch.key,
                generation: fetch.generation,
                content_version: 0,
            };
            self.generations
                .commit(commit, || {
                    write_snapshot(self.store.as_ref(), &fetch.key, self.ttl, &entries)
                })
                .await;
        }
        Ok(entries)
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

const fn flight_error(error: FlightError) -> member::Error {
    match error {
        FlightError::Panicked | FlightError::Abandoned => member::Error::Cancelled,
        FlightError::TimedOut => member::Error::Timeout,
    }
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
    #[serde(default)]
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    units: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    official_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    org: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    suborg: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    sync_source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    chzzk_channel_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    twitch_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    birthday: Option<PlainDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    debut_date: Option<PlainDate>,
}

struct PlainDate(Date);

impl Serialize for PlainDate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!(
            "{:04}-{:02}-{:02}",
            self.0.year(),
            u8::from(self.0.month()),
            self.0.day()
        ))
    }
}

impl<'de> Deserialize<'de> for PlainDate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        parse_plain_date(&raw)
            .map(Self)
            .ok_or_else(|| D::Error::custom(format!("invalid date {raw:?}")))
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
            birthday: member.birthday.map(PlainDate),
            debut_date: member.debut_date.map(PlainDate),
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
    #[serde(default)]
    ko: Vec<String>,
    #[serde(default)]
    ja: Vec<String>,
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
