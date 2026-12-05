use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use super::{Kv, KvError};

#[derive(Default)]
struct State {
    values: HashMap<String, (String, Instant)>,
    queues: HashMap<String, VecDeque<String>>,
}

#[derive(Default)]
pub struct MemoryKv {
    state: Mutex<State>,
    failing: AtomicBool,
    pushed: Notify,
}

impl MemoryKv {
    pub fn fail(&self, failing: bool) {
        self.failing.store(failing, Ordering::SeqCst);
    }

    pub fn push(&self, queue: &str, value: &str) {
        self.lock()
            .queues
            .entry(queue.to_owned())
            .or_default()
            .push_front(value.to_owned());
        self.pushed.notify_waiters();
    }

    pub fn value(&self, key: &str) -> Option<String> {
        let now = Instant::now();
        self.lock()
            .values
            .get(key)
            .filter(|(_, expires)| *expires > now)
            .map(|(value, _)| value.clone())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn check(&self) -> Result<(), KvError> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(KvError::new("memory kv is failing"));
        }
        Ok(())
    }

    fn insert(&self, key: &str, value: &str, ttl: Duration) {
        self.lock()
            .values
            .insert(key.to_owned(), (value.to_owned(), Instant::now() + ttl));
    }

    fn pop(&self, queue: &str) -> Option<String> {
        self.lock()
            .queues
            .get_mut(queue)
            .and_then(VecDeque::pop_back)
    }
}

impl Kv for MemoryKv {
    fn set_nx(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> impl Future<Output = Result<bool, KvError>> + Send {
        let claimed = self.check().map(|()| {
            let fresh = self.value(key).is_none();
            if fresh {
                self.insert(key, value, ttl);
            }
            fresh
        });
        std::future::ready(claimed)
    }

    fn set(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> impl Future<Output = Result<(), KvError>> + Send {
        std::future::ready(self.check().map(|()| self.insert(key, value, ttl)))
    }

    fn get_many(
        &self,
        keys: &[String],
    ) -> impl Future<Output = Result<Vec<Option<String>>, KvError>> + Send {
        let values = self
            .check()
            .map(|()| keys.iter().map(|key| self.value(key)).collect());
        std::future::ready(values)
    }

    fn delete(&self, keys: &[String]) -> impl Future<Output = Result<u64, KvError>> + Send {
        let deleted = self.check().map(|()| {
            let mut state = self.lock();
            keys.iter()
                .filter(|key| state.values.remove(key.as_str()).is_some())
                .map(|_| 1)
                .sum()
        });
        std::future::ready(deleted)
    }

    async fn pop_wait(&self, queue: &str, timeout: Duration) -> Result<Option<String>, KvError> {
        self.check()?;
        let deadline = Instant::now() + timeout;
        loop {
            let pushed = self.pushed.notified();
            if let Some(value) = self.pop(queue) {
                return Ok(Some(value));
            }
            if tokio::time::timeout_at(deadline, pushed).await.is_err() {
                return Ok(None);
            }
        }
    }
}
