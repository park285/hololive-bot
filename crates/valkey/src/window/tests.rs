use std::io;

use tokio::time::Instant;

use super::*;
use crate::testvalkey::{self, Service};

fn dropped() -> RedisError {
    io::Error::from(io::ErrorKind::BrokenPipe).into()
}

fn server_error(kind: ServerErrorKind) -> RedisError {
    (ErrorKind::Server(kind), "server error").into()
}

async fn after_lost_reply(entry: &Entry, connection: &ConnectionManager) -> Vec<i64> {
    let lost = std::sync::OnceLock::new();
    let recovered = recover(60_000, |reconcile| {
        let lost = &lost;
        async move {
            let reply = entry
                .invoke(connection, reconcile.then_some(entry.now_ms + 1))
                .await?;
            if reconcile {
                return Ok(reply);
            }
            lost.set(reply).expect("single initial charge");
            Err(dropped())
        }
    })
    .await
    .expect("recover lost reply");
    let original = lost.into_inner().expect("original reply");
    assert_eq!(recovered[..2], original[..2]);
    if original[0] == 0 {
        assert!((1..original[2]).contains(&recovered[2]));
    } else {
        assert_eq!(recovered[2], 0);
    }
    recovered
}

#[tokio::test]
async fn lost_reply_preserves_one_charge_and_the_last_slot_on_the_api_acl() {
    let valkey = Valkey::connect(&testvalkey::service(Service::Api, 11))
        .await
        .expect("connect");
    let mut connection = valkey.connection();
    let mut entry = Entry {
        key: format!("api:holo:ip:{}", uuid::Uuid::new_v4()),
        member: String::new(),
        now_ms: unix_millis(SystemTime::now()),
        window_ms: 60_000,
        limit: 2,
        ttl_sec: 60,
    };
    for (member, expected) in [("first", 1), ("last", 2), ("denied", 2)] {
        entry.member = member.to_owned();
        let recovered = after_lost_reply(&entry, &connection).await;
        let verdict = decision(&recovered, entry.limit).expect("decision");
        assert_eq!(verdict.allowed, member != "denied");
        assert_eq!(verdict.current, expected);
        let charged: i64 = redis::cmd("ZCARD")
            .arg(&entry.key)
            .query_async(&mut connection)
            .await
            .expect("count");
        assert_eq!(charged, expected);
    }
}

#[tokio::test]
async fn a_disconnect_before_pruning_only_counts_live_entries_without_charging() {
    let valkey = Valkey::connect(&testvalkey::service(Service::Api, 11))
        .await
        .expect("connect");
    let mut connection = valkey.connection();
    let entry = Entry {
        key: format!("api:holo:ip:{}", uuid::Uuid::new_v4()),
        member: "unconfirmed".into(),
        now_ms: 160_000,
        window_ms: 60_000,
        limit: 60,
        ttl_sec: 60,
    };
    let mut seed = redis::cmd("ZADD");
    seed.arg(&entry.key).arg(101_000).arg("expired");
    for index in 0..59 {
        seed.arg(160_500).arg(format!("live-{index}"));
    }
    assert_eq!(seed.query_async::<i64>(&mut connection).await.unwrap(), 60);
    let error = entry
        .invoke(&connection, Some(161_000))
        .await
        .expect_err("only 59 live charges");
    assert_eq!(
        error.kind(),
        ErrorKind::Server(ServerErrorKind::ResponseError)
    );
    let full = Entry { limit: 59, ..entry };
    assert_eq!(
        full.invoke(&connection, Some(161_000)).await.unwrap(),
        [0, 59, 59_500]
    );
    let members: Vec<String> = redis::cmd("ZRANGE")
        .arg(&full.key)
        .arg(0)
        .arg(-1)
        .query_async(&mut connection)
        .await
        .unwrap();
    assert_eq!(members.len(), 60);
    assert_eq!(members[0], "expired");
    assert!(!members.contains(&full.member));
}

#[tokio::test]
async fn disconnect_before_execution_cannot_deny_using_expired_members() {
    let valkey = Valkey::connect(&testvalkey::service(Service::Api, 11))
        .await
        .expect("connect");
    let mut connection = valkey.connection();
    let mut entry = Entry {
        key: format!("api:holo:ip:{}", uuid::Uuid::new_v4()),
        member: "old".to_owned(),
        now_ms: 100_000,
        window_ms: 60_000,
        limit: 2,
        ttl_sec: 60,
    };
    assert_eq!(
        entry.invoke(&connection, None).await.expect("old"),
        [1, 1, 0]
    );
    entry.now_ms += 1;
    entry.member = "live".to_owned();
    assert_eq!(
        entry.invoke(&connection, None).await.expect("live"),
        [1, 2, 0]
    );
    entry.now_ms += 59_000;
    entry.member = "missing".to_owned();
    let error = recover(60_000, |reconcile| {
        let (entry, connection) = (&entry, &connection);
        async move {
            if !reconcile {
                return Err(dropped());
            }
            entry.invoke(connection, Some(160_000)).await
        }
    })
    .await
    .expect_err("expired slot makes the decision unknown");
    assert_eq!(
        error.kind(),
        ErrorKind::Server(ServerErrorKind::ResponseError)
    );
    let members: Vec<String> = redis::cmd("ZRANGE")
        .arg(&entry.key)
        .arg(0)
        .arg(-1)
        .query_async(&mut connection)
        .await
        .expect("read bucket");
    assert_eq!(members, ["old", "live"]);
}

#[tokio::test(start_paused = true)]
async fn admission_ready_at_the_deadline_is_too_late_even_after_reconnection() {
    for disconnect in [false, true] {
        let start = Instant::now();
        let error = recover(60_000, |reconcile| async move {
            if disconnect && !reconcile {
                return Err(dropped());
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
            Ok(vec![1, 1, 0])
        })
        .await
        .expect_err("deadline");
        assert!(error.is_timeout());
        assert_eq!(start.elapsed(), Duration::from_secs(3));
    }
}

#[tokio::test]
async fn lost_denial_cannot_claim_space_freed_by_an_intervening_prune() {
    let valkey = Valkey::connect(&testvalkey::service(Service::Api, 11))
        .await
        .expect("connect");
    let mut connection = valkey.connection();
    let mut entry = Entry {
        key: format!("api:holo:ip:{}", uuid::Uuid::new_v4()),
        member: String::new(),
        now_ms: 100_000,
        window_ms: 60_000,
        limit: 2,
        ttl_sec: 60,
    };
    for member in ["first", "second"] {
        entry.member = member.to_owned();
        let reply = entry.invoke(&connection, None).await.expect("fill");
        assert_eq!(reply[0], 1);
    }
    entry.now_ms += 59_999;
    entry.member = "denied".to_owned();
    let later = Entry {
        key: entry.key.clone(),
        member: "later".to_owned(),
        now_ms: entry.now_ms + 1,
        ..entry
    };
    let error = recover(60_000, |reconcile| {
        let (entry, connection, later) = (&entry, &connection, &later);
        async move {
            let reply = entry
                .invoke(connection, reconcile.then_some(entry.now_ms))
                .await?;
            if reconcile {
                return Ok(reply);
            }
            assert_eq!(reply, [0, 2, 1]);
            assert_eq!(later.invoke(connection, None).await?, [1, 1, 0]);
            Err(dropped())
        }
    })
    .await
    .expect_err("unresolved denial");
    assert_eq!(
        error.kind(),
        ErrorKind::Server(ServerErrorKind::ResponseError)
    );
    let members: Vec<String> = redis::cmd("ZRANGE")
        .arg(&entry.key)
        .arg(0)
        .arg(-1)
        .query_async(&mut connection)
        .await
        .expect("read bucket");
    assert_eq!(members, ["later"]);
    entry.member = later.member;
    entry
        .invoke(&connection, Some(entry.now_ms))
        .await
        .expect_err("same member at another score is not proof of admission");
}

#[tokio::test(start_paused = true)]
async fn reconnect_wait_ages_only_unconfirmed_denials() {
    for (reply, expected) in [
        ([0, 60, 61_000], Some([0, 60, 59_500])),
        ([0, 60, 62_000], Some([0, 60, 60_000])),
        ([0, 60, 1_501], Some([0, 60, 1])),
        ([0, 60, 1_500], None),
        ([0, 61, 1_499], None),
        ([1, 60, 0], Some([1, 60, 0])),
    ] {
        let result = recover(60_000, |reconcile| async move {
            if !reconcile {
                return Err(dropped());
            }
            tokio::time::sleep(Duration::from_millis(1500)).await;
            Ok(reply.to_vec())
        })
        .await;
        match expected {
            Some(verdict) => assert_eq!(result.expect("confirmed"), verdict),
            None => assert_eq!(
                result.expect_err("expired oldest charge").kind(),
                ErrorKind::Server(ServerErrorKind::ResponseError)
            ),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn loading_then_recovery_preserves_a_denial() {
    let start = Instant::now();
    let mut loading = true;
    let result = recover(60_000, |reconcile| {
        assert!(!reconcile);
        std::future::ready(if std::mem::take(&mut loading) {
            Err(server_error(ServerErrorKind::BusyLoading))
        } else {
            Ok(vec![0, 60, 500])
        })
    })
    .await
    .expect("recovered");
    assert_eq!(start.elapsed(), LOADING_BACKOFF);
    let verdict = decision(&result, 60).expect("decision");
    assert!(!verdict.allowed);
    assert_eq!(verdict.retry_after, Duration::from_millis(500));
}

#[tokio::test(start_paused = true)]
async fn persistent_failures_stop_after_one_retry_and_permission_errors_stop_immediately() {
    for (error, expected, cause) in [
        (dropped(), 2, "disconnected"),
        (server_error(ServerErrorKind::BusyLoading), 2, "loading"),
        (server_error(ServerErrorKind::NoPerm), 1, "permission"),
        (server_error(ServerErrorKind::ResponseError), 1, "redis"),
        (
            io::Error::from(io::ErrorKind::TimedOut).into(),
            1,
            "timeout",
        ),
    ] {
        let mut calls = 0;
        let terminal = recover(60_000, |_| {
            calls += 1;
            std::future::ready(Err(error.clone()))
        })
        .await
        .expect_err("unavailable");
        assert_eq!(terminal.kind(), error.kind());
        assert_eq!(command("allow")(terminal).category(), cause);
        assert_eq!(calls, expected);
    }
}

#[tokio::test(start_paused = true)]
async fn loading_backoff_at_the_deadline_cannot_start_another_charge() {
    let start = Instant::now();
    let mut calls = 0;
    let error = recover(60_000, |_| {
        calls += 1;
        async {
            tokio::time::sleep(RESPONSE_TIMEOUT.checked_sub(LOADING_BACKOFF).unwrap()).await;
            Err(server_error(ServerErrorKind::BusyLoading))
        }
    })
    .await
    .expect_err("no time for a new decision");
    assert!(error.is_timeout());
    assert_eq!(calls, 1);
    assert_eq!(start.elapsed(), RESPONSE_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn reconnection_has_only_the_remainder_of_the_first_deadline() {
    let start = Instant::now();
    let mut calls = 0;
    let terminal = recover(60_000, |retry| {
        calls += 1;
        async move {
            if retry {
                return std::future::pending().await;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            Err(dropped())
        }
    })
    .await
    .expect_err("deadline");
    assert!(terminal.is_timeout());
    assert_eq!(calls, 2);
    assert_eq!(start.elapsed(), RESPONSE_TIMEOUT);
}
