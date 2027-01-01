use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hololive_alarm_core::keys;
use hololive_alarm_core::kv::memory::MemoryKv;
use hololive_alarm_core::kv::{Hash, Hashes, Kv, KvError};
use hololive_alarm_core::ledger::Store;
use hololive_alarm_core::payload::{Channel, Stream};
use hololive_db::postgres::{Pool, Querier, Row, Statement, ToSql};
use hololive_dbtest::TestDatabase;
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;
use tokio::sync::Notify;

use super::dedup::{Dedup, NOTIFICATION_TTL};
use super::holodex::LiveSource;
use super::metrics::Metrics;
use super::scan::{Shared, Unstaged};
use super::sessions::Sessions;
use super::targets::Subscribers;

pub fn at(text: &str) -> OffsetDateTime {
    text.parse::<Timestamp>().expect("fixture timestamp").get()
}

pub fn stream(id: &str, status: &str, start: OffsetDateTime) -> Stream {
    let channel = Channel {
        id: "UCchannel".to_owned(),
        name: "Channel".to_owned(),
        ..Channel::default()
    };
    Stream {
        id: id.to_owned(),
        title: format!("title {id}"),
        channel_id: channel.id.clone(),
        channel_name: channel.name.clone(),
        status: status.to_owned(),
        start_scheduled: Timestamp::new(start),
        channel: Some(channel),
        ..Stream::default()
    }
}

pub fn upcoming(id: &str, start: OffsetDateTime) -> Stream {
    stream(id, "upcoming", start)
}

pub fn on_channel(id: &str, mut stream: Stream) -> Stream {
    id.clone_into(&mut stream.channel_id);
    if let Some(channel) = stream.channel.as_mut() {
        id.clone_into(&mut channel.id);
    }
    stream
}

#[derive(Default)]
pub struct TestKv {
    pub kv: MemoryKv,
    hashes: Mutex<HashMap<String, Hash>>,
    failing: AtomicBool,
    stalled: AtomicBool,
    delayed_claim: Mutex<Option<DelayedClaim>>,
    delete_delay: Mutex<Duration>,
    acquired: Mutex<Vec<String>>,
    ttls: Mutex<HashMap<String, Duration>>,
}

struct DelayedClaim {
    earlier_calls: usize,
    reply: Arc<Notify>,
}

impl TestKv {
    pub fn fail(&self, failing: bool) {
        self.kv.fail(failing);
        self.failing.store(failing, Ordering::SeqCst);
    }

    pub fn stall_hashes(&self, stalled: bool) {
        self.stalled.store(stalled, Ordering::SeqCst);
    }

    pub async fn corrupt_schedule(&self, room: &str, stream: &Stream) {
        let index = keys::Event {
            room_id: room,
            channel_id: &stream.channel_id,
            stream_id: &stream.id,
            title: &stream.title,
        }
        .schedule_index();
        self.set(&index, "{", NOTIFICATION_TTL)
            .await
            .expect("corrupt schedule index");
    }

    fn stall(&self) -> impl Future<Output = ()> + Send + use<> {
        let stalled = self.stalled.load(Ordering::SeqCst);
        async move {
            if stalled {
                std::future::pending::<()>().await;
            }
        }
    }

    pub fn delay_claim_reply(&self, earlier_calls: usize) -> Arc<Notify> {
        let reply = Arc::new(Notify::new());
        *guard(&self.delayed_claim) = Some(DelayedClaim {
            earlier_calls,
            reply: Arc::clone(&reply),
        });
        reply
    }

    fn delayed_reply(&self) -> Option<Arc<Notify>> {
        let mut delayed = guard(&self.delayed_claim);
        if let Some(claim) = delayed.as_mut().filter(|claim| claim.earlier_calls > 0) {
            claim.earlier_calls -= 1;
            return None;
        }
        delayed.take().map(|claim| claim.reply)
    }

    pub fn delay_delete(&self, delay: Duration) {
        *guard(&self.delete_delay) = delay;
    }

    pub fn acquired(&self) -> Vec<String> {
        guard(&self.acquired).clone()
    }

    pub async fn elapse(&self, elapsed: Duration) {
        let expired: Vec<String> = {
            let mut ttls = guard(&self.ttls);
            let expired = ttls
                .iter()
                .filter(|(_, ttl)| **ttl <= elapsed)
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>();
            ttls.retain(|_, ttl| *ttl > elapsed);
            for ttl in ttls.values_mut() {
                *ttl -= elapsed;
            }
            expired
        };
        self.kv.delete(&expired).await.expect("expire test keys");
    }

    pub fn hash(&self, key: &str) -> Hash {
        self.lock().get(key).cloned().unwrap_or_default()
    }

    pub fn value(&self, key: &str) -> Option<String> {
        self.kv.value(key)
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Hash>> {
        self.hashes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn check(&self) -> Result<(), KvError> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(KvError::new("test kv is failing"));
        }
        Ok(())
    }
}

impl Kv for TestKv {
    fn set_nx(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> impl Future<Output = Result<bool, KvError>> + Send {
        let delayed = self.delayed_reply();
        let written = self.kv.set_nx(key, value, ttl);
        let key = key.to_owned();
        async move {
            let acquired = written.await;
            if matches!(acquired, Ok(true)) {
                guard(&self.ttls).insert(key.clone(), ttl);
                guard(&self.acquired).push(key);
            }
            if let Some(reply) = delayed {
                reply.notified().await;
            }
            acquired
        }
    }

    fn set(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> impl Future<Output = Result<(), KvError>> + Send {
        guard(&self.ttls).insert(key.to_owned(), ttl);
        self.kv.set(key, value, ttl)
    }

    fn get_many(
        &self,
        keys: &[String],
    ) -> impl Future<Output = Result<Vec<Option<String>>, KvError>> + Send {
        self.kv.get_many(keys)
    }

    fn delete(&self, keys: &[String]) -> impl Future<Output = Result<u64, KvError>> + Send {
        let delay = *guard(&self.delete_delay);
        async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            if self.check().is_ok() {
                let mut hashes = self.lock();
                for key in keys {
                    hashes.remove(key);
                }
            }
            self.kv.delete(keys).await
        }
    }

    fn pop_wait(
        &self,
        queue: &str,
        timeout: Duration,
    ) -> impl Future<Output = Result<Option<String>, KvError>> + Send {
        self.kv.pop_wait(queue, timeout)
    }
}

impl Hashes for TestKv {
    fn hash_all(&self, keys: &[String]) -> impl Future<Output = Result<Vec<Hash>, KvError>> + Send {
        let stall = self.stall();
        let hashes = self
            .check()
            .map(|()| keys.iter().map(|key| self.hash(key)).collect());
        async move {
            stall.await;
            hashes
        }
    }

    fn hash_merge(
        &self,
        key: &str,
        fields: &[(String, String)],
        _ttl: Duration,
    ) -> impl Future<Output = Result<(), KvError>> + Send {
        let stall = self.stall();
        let merged = self.check().map(|()| {
            self.lock()
                .entry(key.to_owned())
                .or_default()
                .extend(fields.iter().cloned());
        });
        async move {
            stall.await;
            merged
        }
    }
}

pub const ROLE: &str = "hololive_alarm_worker";
pub const MEKPARK: &str = "UC3OH5FKQ3qtl4uRme_vZTgA";

const SUBSCRIBE: Statement = Statement::asset(
    "INSERT INTO alarms (room_id, user_id, channel_id, alarm_types, host_id, created_at)
     VALUES ($1, 'user', $2, $3::text[]::alarm_type[], $4, now() + make_interval(secs => (SELECT count(*) FROM alarms)))",
);

#[derive(Clone, Copy)]
pub struct Alarm<'a> {
    pub room: &'a str,
    pub channel: &'a str,
    pub types: &'a [&'a str],
    pub host: &'a str,
}

impl<'a> Alarm<'a> {
    pub const fn live(room: &'a str, channel: &'a str) -> Self {
        Self {
            room,
            channel,
            types: &["LIVE"],
            host: "",
        }
    }
}

pub struct Database {
    pub db: TestDatabase,
    pub pool: Pool,
}

impl Database {
    pub async fn new() -> Self {
        let db = TestDatabase::new().await;
        let pool = db.open_role_pool(ROLE).await;
        Self { db, pool }
    }

    pub async fn exec(&self, sql: &'static str, params: &[&(dyn ToSql + Sync)]) -> u64 {
        self.db
            .pool()
            .acquire()
            .await
            .expect("admin lease")
            .execute(&Statement::asset(sql), params)
            .await
            .unwrap_or_else(|error| panic!("admin execute {sql}: {error}"))
    }

    pub async fn rows(&self, sql: &'static str, params: &[&(dyn ToSql + Sync)]) -> Vec<Row> {
        self.db
            .pool()
            .acquire()
            .await
            .expect("admin lease")
            .query(&Statement::asset(sql), params)
            .await
            .unwrap_or_else(|error| panic!("admin query {sql}: {error}"))
    }

    pub async fn subscribe(&self, alarms: &[Alarm<'_>]) {
        let lease = self.db.pool().acquire().await.expect("admin lease");
        for alarm in alarms {
            let types: Vec<String> = alarm.types.iter().map(|kind| (*kind).to_owned()).collect();
            lease
                .execute(
                    &SUBSCRIBE,
                    &[&alarm.room, &alarm.channel, &types, &alarm.host],
                )
                .await
                .expect("subscribe room");
        }
    }
}

#[derive(Default)]
pub struct FakeHolodex {
    streams: Mutex<Vec<Stream>>,
    calls: Mutex<Vec<Vec<String>>>,
    delay: Mutex<Duration>,
    failing: AtomicBool,
}

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FakeHolodex {
    pub fn set(&self, streams: Vec<Stream>) {
        *guard(&self.streams) = streams;
    }

    pub fn delay(&self, delay: Duration) {
        *guard(&self.delay) = delay;
    }

    pub fn fail(&self, failing: bool) {
        self.failing.store(failing, Ordering::SeqCst);
    }

    pub fn calls(&self) -> Vec<Vec<String>> {
        guard(&self.calls).clone()
    }
}

impl LiveSource for FakeHolodex {
    fn live_status(
        &self,
        channels: &[String],
    ) -> impl Future<Output = Result<Vec<Stream>, hololive_holodex::Error>> + Send {
        guard(&self.calls).push(channels.to_vec());
        let delay = *guard(&self.delay);
        let outcome = if self.failing.load(Ordering::SeqCst) {
            Err(hololive_holodex::Error::CircuitOpen)
        } else {
            Ok(guard(&self.streams).clone())
        };
        async move {
            tokio::time::sleep(delay).await;
            outcome
        }
    }
}

impl<T: LiveSource> LiveSource for Arc<T> {
    fn live_status(
        &self,
        channels: &[String],
    ) -> impl Future<Output = Result<Vec<Stream>, hololive_holodex::Error>> + Send {
        T::live_status(self, channels)
    }
}

pub fn shared(pool: &Pool, kv: Arc<TestKv>) -> Shared<TestKv> {
    Shared {
        dedup: Dedup::new(kv),
        subscribers: Subscribers::new(pool.clone()),
        sessions: Sessions::new(pool.clone()),
        ledger: Store::new(pool.clone()),
        metrics: Arc::new(Metrics::default()),
        tiers: Mutex::default(),
        unstaged: Unstaged::default(),
    }
}
