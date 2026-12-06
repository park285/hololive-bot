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
            let now = Instant::now();
            let mut state = self.lock();
            if state
                .values
                .get(key)
                .is_some_and(|(_, expires)| *expires > now)
            {
                return false;
            }
            state
                .values
                .insert(key.to_owned(), (value.to_owned(), now + ttl));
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
                        .filter(|(_, expires)| *expires > now)
                        .map(|(value, _)| value.clone())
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

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::time::Duration;

    use super::MemoryKv;
    use crate::kv::Kv;

    fn claim_after_barrier(
        kv: &MemoryKv,
        barrier: &Barrier,
        handle: &tokio::runtime::Handle,
        key: &str,
    ) -> bool {
        barrier.wait();
        handle
            .block_on(kv.set_nx(key, "1", Duration::from_secs(60)))
            .expect("memory kv set_nx")
    }

    fn race_set_nx_round(
        kv: &MemoryKv,
        handle: &tokio::runtime::Handle,
        key: &str,
        threads: usize,
    ) -> usize {
        let barrier = Barrier::new(threads);
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(threads);
            for _ in 0..threads {
                handles.push(scope.spawn(|| claim_after_barrier(kv, &barrier, handle, key)));
            }
            let mut wins = 0;
            for thread in handles {
                wins += usize::from(thread.join().expect("join thread"));
            }
            wins
        })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn set_nx_claims_key_once_under_concurrent_threads() {
        let kv = MemoryKv::default();
        let handle = tokio::runtime::Handle::current();

        for round in 0..200 {
            let key = format!("race-key-{round}");
            let wins = race_set_nx_round(&kv, &handle, &key, 4);
            assert_eq!(wins, 1, "round {round} had {wins} winners");
        }
    }
}
