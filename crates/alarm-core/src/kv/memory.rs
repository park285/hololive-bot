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
mod tests {
    use std::sync::{Arc, Barrier};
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

    async fn race_pop_wait_round(kv: &Arc<MemoryKv>, round: usize) {
        let queue = format!("race-queue-{round}");
        let expected = format!("item-{round}");
        let barrier = Arc::new(tokio::sync::Barrier::new(2));

        let consumer_kv = Arc::clone(kv);
        let consumer_queue = queue.clone();
        let consumer_barrier = Arc::clone(&barrier);
        let consumer = tokio::spawn(async move {
            consumer_barrier.wait().await;
            consumer_kv
                .pop_wait(&consumer_queue, Duration::from_secs(5))
                .await
        });

        let producer_kv = Arc::clone(kv);
        let producer_value = expected.clone();
        let producer = tokio::spawn(async move {
            barrier.wait().await;
            producer_kv.push(&queue, &producer_value);
        });

        producer.await.expect("producer task");
        let popped = tokio::time::timeout(Duration::from_secs(1), consumer)
            .await
            .unwrap_or_else(|_| panic!("round {round} lost wakeup"))
            .expect("consumer task")
            .expect("pop_wait succeeds");
        assert_eq!(popped.as_deref(), Some(expected.as_str()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn pop_wait_never_loses_wakeup_under_tight_race() {
        let kv = Arc::new(MemoryKv::default());
        for round in 0..500 {
            race_pop_wait_round(&kv, round).await;
        }
    }

    #[tokio::test]
    async fn pop_wait_wakes_immediately_on_fail_injection() {
        let kv = Arc::new(MemoryKv::default());
        let waiter_kv = Arc::clone(&kv);
        let waiter = tokio::spawn(async move {
            waiter_kv
                .pop_wait("fail-queue", Duration::from_secs(30))
                .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        kv.fail(true);
        let result = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("pop_wait woke immediately on fail injection")
            .expect("waiter task");
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn duration_max_does_not_overflow_in_kv_operations() {
        let kv = Arc::new(MemoryKv::default());
        kv.set("k-max", "v1", Duration::MAX)
            .await
            .expect("set with Duration::MAX");
        assert_eq!(kv.value("k-max").as_deref(), Some("v1"));
        let values = kv
            .get_many(&["k-max".to_owned()])
            .await
            .expect("get_many with Duration::MAX");
        assert_eq!(values, vec![Some("v1".to_owned())]);

        assert!(
            kv.set_nx("k-nx-max", "v2", Duration::MAX)
                .await
                .expect("first set_nx with Duration::MAX")
        );
        assert!(
            !kv.set_nx("k-nx-max", "v3", Duration::MAX)
                .await
                .expect("second set_nx with Duration::MAX")
        );

        let waiter_kv = Arc::clone(&kv);
        let waiter = tokio::spawn(async move { waiter_kv.pop_wait("q-max", Duration::MAX).await });
        tokio::time::sleep(Duration::from_millis(10)).await;
        kv.push("q-max", "payload");
        let popped = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("pop_wait with Duration::MAX completes")
            .expect("waiter task")
            .expect("pop_wait succeeds");
        assert_eq!(popped.as_deref(), Some("payload"));
    }
}
