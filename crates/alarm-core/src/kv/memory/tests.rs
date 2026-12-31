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
