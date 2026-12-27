use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_alarm_core::keys;
use hololive_alarm_core::kv::{Hashes, Kv};
use hololive_valkey::Valkey;
use hololive_valkey::testvalkey::{self, Service};

use super::ValkeyKv;

const VALKEY_DB: i64 = 8;
const TTL: Duration = Duration::from_secs(30);

fn unique(name: &str) -> String {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    format!("acl-contract-{name}-{}-{nonce}", std::process::id())
}

async fn worker_kv() -> ValkeyKv {
    let valkey = Valkey::connect(&testvalkey::service(Service::Worker, VALKEY_DB))
        .await
        .expect("worker valkey");
    ValkeyKv::new(valkey)
}

#[tokio::test]
async fn every_adapter_call_runs_under_the_production_worker_acl() {
    let kv = worker_kv().await;
    let claim = format!("{}{}", keys::CLAIM, unique("claim"));
    let marker = keys::notified(&unique("marker"));
    let hash = keys::notified(&unique("hash"));
    let missing = keys::notified(&unique("missing"));
    let queue = format!("youtube:delivery:{}", unique("queue"));

    assert!(kv.set_nx(&claim, "1", TTL).await.expect("set_nx"));
    assert!(!kv.set_nx(&claim, "2", TTL).await.expect("repeat set_nx"));
    kv.set(&marker, "sent", TTL).await.expect("set");
    assert_eq!(
        kv.get_many(&[claim.clone(), marker.clone(), missing])
            .await
            .expect("get_many"),
        [Some("1".to_owned()), Some("sent".to_owned()), None]
    );

    kv.hash_merge(&hash, &[("live".to_owned(), "1".to_owned())], TTL)
        .await
        .expect("hash_merge");
    kv.hash_merge(&hash, &[("target".to_owned(), "2".to_owned())], TTL)
        .await
        .expect("second hash_merge");
    let expected = HashMap::from([
        ("live".to_owned(), "1".to_owned()),
        ("target".to_owned(), "2".to_owned()),
    ]);
    assert_eq!(
        kv.hash_all(std::slice::from_ref(&hash))
            .await
            .expect("hash_all"),
        [expected]
    );

    assert_eq!(
        kv.pop_wait(&queue, Duration::from_millis(100))
            .await
            .expect("pop_wait"),
        None
    );
    assert_eq!(kv.delete(&[claim, marker, hash]).await.expect("delete"), 3);
}
