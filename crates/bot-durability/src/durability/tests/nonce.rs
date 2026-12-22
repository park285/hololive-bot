use std::time::Duration;

use hololive_shared::sha256::sha256;

use super::fixture::{self, ManualClock};
use crate::durability::{Invalid, Priority, WebhookNonceStore, WriteOptions};

const TTL: Duration = Duration::from_mins(10);

#[tokio::test]
async fn a_nonce_is_reserved_once_per_window() {
    let fixture = fixture::open().await;
    let clock = ManualClock::starting_now();
    let nonces = WebhookNonceStore::new(clock.install(&fixture.store));
    let digest = sha256(b"signed-request").to_vec();
    assert!(!check(&nonces).await, "the first check reserves");
    let expiry_sql = "SELECT expires_at FROM bot_webhook_nonces WHERE digest = ?1";
    let expiry = fixture.int(expiry_sql, vec![digest.clone().into()]).await;
    assert_eq!(expiry, clock.now() + 600_000);
    assert!(check(&nonces).await, "a repeated check is a duplicate");
    assert_eq!(
        fixture.int(expiry_sql, vec![digest.into()]).await,
        expiry,
        "a duplicate never extends the window"
    );
    clock.set(expiry);
    assert!(
        !check(&nonces).await,
        "an expired reservation is taken again"
    );
    assert!(check(&nonces).await);
    let rejected = nonces
        .is_duplicate("signed-request", Duration::ZERO)
        .await
        .expect_err("ttl");
    assert_eq!(
        rejected.invalid(),
        Some(Invalid::Duration("webhook nonce ttl"))
    );
    assert!(
        !nonces
            .is_duplicate("short-lived", Duration::from_mins(1))
            .await
            .expect("nonce check")
    );
    let short = sha256(b"short-lived").to_vec();
    assert_eq!(
        fixture.int(expiry_sql, vec![short.into()]).await,
        clock.now() + 60_000,
        "the store keeps the ttl it receives"
    );
}

async fn check(nonces: &WebhookNonceStore) -> bool {
    nonces
        .is_duplicate("signed-request", TTL)
        .await
        .expect("nonce check")
}

#[tokio::test]
async fn each_check_prunes_at_most_64_expired_nonces() {
    let fixture = fixture::open().await;
    let clock = ManualClock::starting_now();
    let nonces = WebhookNonceStore::new(clock.install(&fixture.store));
    fixture
        .exec(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 70) INSERT INTO bot_webhook_nonces (digest, expires_at) SELECT unhex(printf('%064x', i)), ?1 FROM n",
            vec![(clock.now() - 60_000).into()],
        )
        .await;
    assert!(!check(&nonces).await);
    let expired = fixture
        .int(
            "SELECT count(*) FROM bot_webhook_nonces WHERE expires_at <= ?1",
            vec![clock.now().into()],
        )
        .await;
    assert_eq!(expired, 6);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_priority_nonce_write_runs_before_a_queued_normal_write() {
    let fixture = fixture::open().await;
    let (release, holder) = fixture::hold_writer(&fixture.store).await;
    let normal = WebhookNonceStore::new(fixture.store.clone());
    let priority = WebhookNonceStore::new(fixture.store.with_write(WriteOptions {
        priority: Priority::High,
        deadline: None,
    }));
    let normal = tokio::spawn(async move { normal.is_duplicate("settlement", TTL).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let priority = tokio::spawn(async move { priority.is_duplicate("settlement", TTL).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    release.send(()).expect("release the writer");
    holder.await.expect("holder task");
    assert!(
        !priority.await.expect("task").expect("priority"),
        "the priority write reserves first"
    );
    assert!(normal.await.expect("task").expect("normal"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_nonce_write_that_misses_its_budget_leaves_no_nonce_behind() {
    let fixture = fixture::open().await;
    for (budgeted, stored) in [(false, true), (true, false)] {
        let key = format!("late-{budgeted}");
        let (release, holder) = fixture::hold_writer(&fixture.store).await;
        let nonces = WebhookNonceStore::new(fixture.store.clone());
        let nonces = if budgeted {
            nonces.within(Duration::from_millis(100))
        } else {
            nonces
        };
        let caller = nonces.clone();
        let probe = key.clone();
        let late = tokio::spawn(async move { caller.is_duplicate(&probe, TTL).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        release.send(()).expect("release the writer");
        holder.await.expect("holder task");
        let first = late.await.expect("task");
        assert_eq!(first.is_err(), budgeted, "{first:?}");

        let again = WebhookNonceStore::new(fixture.store.clone())
            .is_duplicate(&key, TTL)
            .await
            .expect("check");
        assert_eq!(again, stored, "budgeted={budgeted}");
    }
}
