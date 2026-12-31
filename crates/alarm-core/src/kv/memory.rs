use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use super::{Kv, KvError};

struct Entry {
    value: String,
    expires: Option<Instant>,
}

impl Entry {
    fn alive(&self, now: Instant) -> bool {
        self.expires.is_none_or(|expires| expires > now)
    }
}

#[derive(Default)]
struct State {
    values: HashMap<String, Entry>,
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
        if failing {
            self.pushed.notify_waiters();
        }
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
            .filter(|entry| entry.alive(now))
            .map(|entry| entry.value.clone())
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
        let entry = Entry {
            value: value.to_owned(),
            expires: Instant::now().checked_add(ttl),
        };
        self.lock().values.insert(key.to_owned(), entry);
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
            let now = Instant::now();
            let mut state = self.lock();
            if state.values.get(key).is_some_and(|entry| entry.alive(now)) {
                return false;
            }
            let entry = Entry {
                value: value.to_owned(),
                expires: now.checked_add(ttl),
            };
            state.values.insert(key.to_owned(), entry);
            true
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
        let values = self.check().map(|()| {
            let now = Instant::now();
            let state = self.lock();
            keys.iter()
                .map(|key| {
                    state
                        .values
                        .get(key)
                        .filter(|entry| entry.alive(now))
                        .map(|entry| entry.value.clone())
                })
                .collect()
        });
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
        let deadline = Instant::now().checked_add(timeout);
        loop {
            self.check()?;
            let mut pushed = std::pin::pin!(self.pushed.notified());
            pushed.as_mut().enable();
            self.check()?;
            if let Some(value) = self.pop(queue) {
                return Ok(Some(value));
            }
            let Some(deadline) = deadline else {
                pushed.await;
                continue;
            };
            if tokio::time::timeout_at(deadline, pushed).await.is_err() {
                return Ok(None);
            }
        }
    }
}

#[cfg(test)]
mod tests;
