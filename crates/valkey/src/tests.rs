mod cachesettings;

use std::time::{Duration, SystemTime};

use hololive_shared::coordination::{Cache, Limiter, SharedState};
use hololive_shared::secret::Secret;

use crate::testvalkey;

use super::deadline::remaining_millis;
use super::window::ttl_seconds;
use super::{
    Channel, Config, DualSlidingWindow, DualWindowDecision, DualWindowRequest, Error, Refresh,
    Signal, Signaler, SlidingWindow, Valkey, unix_millis,
};

fn unique(name: &str) -> String {
    format!("test:{name}:{}", uuid::Uuid::new_v4())
}

async fn connect(db: i64) -> Valkey {
    Valkey::connect(&testvalkey::config(db))
        .await
        .expect("test valkey")
}

async fn raw(valkey: &Valkey, args: &[&str]) -> redis::Value {
    let mut command = redis::cmd(args[0]);
    for arg in &args[1..] {
        command.arg(*arg);
    }
    command
        .query_async(&mut valkey.connection())
        .await
        .expect("raw command")
}

fn millis(at: SystemTime) -> i64 {
    unix_millis(at)
}

#[tokio::test]
async fn connections_use_tls_acl_credentials_and_the_selected_database() {
    let key = unique("db");
    let until = SystemTime::now() + Duration::from_secs(30);
    let first = connect(3).await;
    let second = connect(4).await;

    first.extend(&key, until).await.expect("extend");

    assert_eq!(
        first.deadline(&key).await.expect("db 3").map(millis),
        Some(millis(until))
    );
    assert_eq!(second.deadline(&key).await.expect("db 4"), None);
}

#[tokio::test]
async fn connections_fail_closed_on_bad_credentials_or_untrusted_servers() {
    let mut wrong_password = testvalkey::config(0);
    wrong_password.password = Secret::new("not-the-password");
    let directory = tempfile::tempdir().expect("tempdir");
    let other_ca = directory.path().join("other.pem");
    let key = rcgen::KeyPair::generate().expect("key");
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).expect("params");
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    std::fs::write(&other_ca, params.self_signed(&key).expect("ca").pem()).expect("write ca");
    let mut untrusted = testvalkey::config(0);
    untrusted.tls_ca_file = other_ca.to_string_lossy().into_owned();
    let mut plaintext = testvalkey::config(0);
    plaintext.tls_ca_file = String::new();

    for config in [wrong_password, untrusted, plaintext] {
        assert!(Valkey::connect(&config).await.is_err());
    }
}

#[tokio::test]
async fn invalid_endpoint_configuration_is_rejected_before_dialing() {
    let directory = tempfile::tempdir().expect("tempdir");
    let empty = directory.path().join("empty.pem");
    std::fs::write(&empty, "not a certificate").expect("write");
    let both = Config {
        socket_path: "/run/valkey.sock".to_owned(),
        tls_ca_file: empty.to_string_lossy().into_owned(),
        ..Config::default()
    };
    let no_certificates = Config {
        host: "localhost".to_owned(),
        port: 6379,
        tls_ca_file: empty.to_string_lossy().into_owned(),
        ..Config::default()
    };
    let oversized_path = directory.path().join("oversized.pem");
    std::fs::write(&oversized_path, vec![b'a'; (1 << 20) + 1]).expect("write oversized");
    let oversized = Config {
        host: "localhost".to_owned(),
        port: 6379,
        tls_ca_file: oversized_path.to_string_lossy().into_owned(),
        ..Config::default()
    };
    let plaintext_password = Config {
        host: "localhost".to_owned(),
        port: 6379,
        password: Secret::new("secret"),
        ..Config::default()
    };

    for config in [both, no_certificates, oversized, plaintext_password] {
        assert!(matches!(
            Valkey::connect(&config).await,
            Err(Error::Config(_))
        ));
    }
}

#[tokio::test]
async fn records_are_refreshed_only_when_their_prefix_matches() {
    let valkey = connect(0).await;
    let key = unique("refresh");
    let ttl = Duration::from_secs(60);
    assert_eq!(
        valkey
            .refresh_matching(&key, b"hash", ttl)
            .await
            .expect("missing"),
        Refresh::Missing
    );
    valkey
        .set_bytes(&key, b"hash-and-pages", Duration::from_secs(5))
        .await
        .expect("seed");
    assert_eq!(
        valkey
            .refresh_matching(&key, b"other", ttl)
            .await
            .expect("mismatch"),
        Refresh::Mismatched
    );
    let redis::Value::Int(before) = raw(&valkey, &["PTTL", &key]).await else {
        panic!("PTTL reply");
    };
    assert!(before <= 5_000, "{before}");
    assert_eq!(
        valkey
            .refresh_matching(&key, b"hash", ttl)
            .await
            .expect("match"),
        Refresh::Extended
    );
    let redis::Value::Int(after) = raw(&valkey, &["PTTL", &key]).await else {
        panic!("PTTL reply");
    };
    assert!((55_000..=60_000).contains(&after), "{after}");
    assert_eq!(
        valkey.get_bytes(&key).await.expect("read"),
        Some(b"hash-and-pages".to_vec())
    );
}

#[tokio::test]
async fn shared_deadlines_only_move_forward_and_expire_with_their_deadline() {
    let valkey = connect(0).await;
    let key = unique("extend");
    let now = SystemTime::now();
    let later = now + Duration::from_secs(20);

    valkey
        .extend(&key, now + Duration::from_secs(10))
        .await
        .expect("first");
    valkey
        .extend(&key, now + Duration::from_secs(5))
        .await
        .expect("earlier");
    let kept = valkey.deadline(&key).await.expect("read");
    valkey.extend(&key, later).await.expect("later");
    valkey
        .extend(&key, now - Duration::from_secs(1))
        .await
        .expect("past");

    assert_eq!(
        kept.map(millis),
        Some(millis(now + Duration::from_secs(10)))
    );
    assert_eq!(
        valkey.deadline(&key).await.expect("read").map(millis),
        Some(millis(later))
    );
    let redis::Value::Int(ttl) = raw(&valkey, &["PTTL", &key]).await else {
        panic!("PTTL reply");
    };
    assert!((15_000..=20_000).contains(&ttl), "{ttl}");
}

#[tokio::test]
async fn shared_circuits_open_once_and_report_their_deadline() {
    let valkey = connect(0).await;
    let key = unique("open");
    let until = SystemTime::now() + Duration::from_secs(30);

    let first = valkey.open_once(&key, until).await.expect("first");
    let second = valkey
        .open_once(&key, until + Duration::from_secs(30))
        .await
        .expect("second");
    let past = valkey
        .open_once(&unique("past"), SystemTime::now() - Duration::from_secs(1))
        .await
        .expect("past");

    assert!(first);
    assert!(!second);
    assert!(!past);
    assert_eq!(
        valkey.deadline(&key).await.expect("read").map(millis),
        Some(millis(until))
    );
}

#[tokio::test]
async fn unreadable_deadlines_are_errors_not_absent_values() {
    let valkey = connect(0).await;
    let key = unique("malformed");
    raw(&valkey, &["SET", &key, "soon", "EX", "30"]).await;

    let result = valkey.deadline(&key).await;

    assert!(result.is_err());
}

#[tokio::test]
async fn sliding_windows_deny_past_the_limit_until_the_oldest_entry_leaves() {
    let valkey = connect(0).await;
    let prefix = unique("window");
    let limiter = SlidingWindow::new(&valkey, &prefix);
    let window = Duration::from_millis(400);

    let first = limiter
        .allow("holodex:api:users:live", 2, window)
        .await
        .expect("1");
    let second = limiter
        .allow("holodex:api:users:live", 2, window)
        .await
        .expect("2");
    let denied = limiter
        .allow("holodex:api:users:live", 2, window)
        .await
        .expect("3");
    tokio::time::sleep(denied.retry_after + Duration::from_millis(20)).await;
    let reopened = limiter
        .allow("holodex:api:users:live", 2, window)
        .await
        .expect("4");

    assert!(first.allowed && second.allowed);
    assert_eq!((first.current, second.current), (1, 2));
    assert!(!denied.allowed);
    assert_eq!(denied.current, 2);
    assert!(denied.retry_after > Duration::ZERO && denied.retry_after <= window);
    assert!(reopened.allowed);
    let key = format!("{prefix}:holodex:api:users:live");
    assert_eq!(raw(&valkey, &["EXISTS", &key]).await, redis::Value::Int(1));
}

#[tokio::test]
async fn sliding_windows_sharing_a_bucket_record_every_simultaneous_request() {
    let valkey = connect(0).await;
    let prefix = unique("shared-window");
    let window = Duration::from_secs(30);
    let first = SlidingWindow::new(&valkey, &prefix);
    let second = SlidingWindow::new(&valkey, &prefix);

    for _ in 0..20 {
        let (one, two) = tokio::join!(
            first.allow("bucket", 40, window),
            second.allow("bucket", 40, window),
        );
        assert!(one.expect("first").allowed && two.expect("second").allowed);
    }

    let key = format!("{prefix}:bucket");
    assert_eq!(raw(&valkey, &["ZCARD", &key]).await, redis::Value::Int(40));
}

#[tokio::test]
async fn sliding_windows_reject_invalid_requests_without_touching_valkey() {
    let valkey = connect(0).await;
    let limiter = SlidingWindow::new(&valkey, "");

    for (bucket, limit, window) in [
        ("", 1, Duration::from_secs(1)),
        ("bucket", 0, Duration::from_secs(1)),
        ("bucket", 1, Duration::from_micros(10)),
    ] {
        assert!(limiter.allow(bucket, limit, window).await.is_err());
    }
}

#[test]
fn window_ttl_rounds_up_to_whole_seconds() {
    let cases = [(1, 1), (1_000, 1), (1_001, 2), (5_000, 5)];

    for (window_ms, seconds) in cases {
        assert_eq!(
            ttl_seconds(Duration::from_millis(window_ms)),
            seconds,
            "{window_ms}"
        );
    }
}

#[test]
fn deadline_ttls_round_to_the_nearest_millisecond_with_a_floor_of_one() {
    let now = SystemTime::now();
    let cases = [
        (None, None),
        (Some(0), None),
        (Some(100), Some(1)),
        (Some(1_499), Some(1)),
        (Some(1_500), Some(2)),
    ];

    for (ahead_micros, expected) in cases {
        let until = ahead_micros.map_or_else(
            || now - Duration::from_secs(1),
            |micros| now + Duration::from_micros(micros),
        );
        assert_eq!(remaining_millis(until, now), expected, "{ahead_micros:?}");
    }
}

fn int(value: &redis::Value) -> i64 {
    match value {
        redis::Value::Int(value) => *value,
        other => panic!("expected integer reply, got {other:?}"),
    }
}

#[tokio::test]
async fn shared_cache_distinguishes_a_miss_from_a_failed_read() {
    let valkey = connect(5).await;
    let cache: &dyn Cache = &valkey;
    let key = unique("cache");
    assert_eq!(cache.get(&key).await.expect("cache miss"), None);
    cache
        .set(&key, "cached".to_owned(), Duration::from_secs(30))
        .await
        .expect("cache write");
    assert_eq!(
        cache.get(&key).await.expect("cache hit").as_deref(),
        Some("cached")
    );
    let ttl = int(&raw(&valkey, &["PTTL", &key]).await);
    assert!((1..=30_000).contains(&ttl), "{ttl}");
    valkey
        .set_bytes(&key, &[0xff], Duration::from_secs(30))
        .await
        .expect("non-UTF-8 value");
    let error = cache.get(&key).await.expect_err("invalid cache text");
    assert!(error.0.is::<Error>());
}

#[tokio::test]
async fn set_if_absent_claims_once_and_carries_its_ttl() {
    let valkey = connect(5).await;
    let key = unique("claim");
    let missing = unique("missing");
    assert!(
        valkey
            .set_nx(&key, "first", Duration::from_secs(30))
            .await
            .expect("claim")
    );
    assert!(
        !valkey
            .set_nx(&key, "second", Duration::from_secs(30))
            .await
            .expect("reclaim")
    );
    assert_eq!(
        valkey
            .get_many(&[key.clone(), missing])
            .await
            .expect("read"),
        [Some("first".to_owned()), None]
    );
    let ttl = int(&raw(&valkey, &["PTTL", &key]).await);
    assert!((1..=30_000).contains(&ttl), "{ttl}");
}

#[tokio::test]
async fn set_overwrites_and_delete_counts_only_existing_keys() {
    let valkey = connect(5).await;
    let key = unique("value");
    valkey
        .set(&key, "old", Duration::from_secs(30))
        .await
        .expect("set");
    valkey
        .set(&key, "new", Duration::from_secs(30))
        .await
        .expect("overwrite");
    assert_eq!(
        valkey
            .get_many(std::slice::from_ref(&key))
            .await
            .expect("read"),
        [Some("new".to_owned())]
    );
    assert_eq!(
        valkey
            .delete(&[key.clone(), unique("absent")])
            .await
            .expect("delete"),
        1
    );
    assert_eq!(valkey.get_many(&[key]).await.expect("reread"), [None]);
    assert_eq!(valkey.delete(&[]).await.expect("empty delete"), 0);
}

#[tokio::test]
async fn hashes_merge_fields_and_read_back_per_key() {
    let valkey = connect(5).await;
    let key = unique("hash");
    let pair = |field: &str, value: &str| (field.to_owned(), value.to_owned());
    valkey
        .hash_merge(&key, &[pair("notified_at", "1")], Duration::from_secs(30))
        .await
        .expect("merge");
    valkey
        .hash_merge(
            &key,
            &[pair("stream_id", "v1"), pair("notified_at", "2")],
            Duration::from_secs(30),
        )
        .await
        .expect("merge again");
    let hashes = valkey
        .hash_all(&[key.clone(), unique("none")])
        .await
        .expect("read");
    let expected: std::collections::HashMap<String, String> =
        [pair("notified_at", "2"), pair("stream_id", "v1")]
            .into_iter()
            .collect();
    assert_eq!(hashes, [expected, std::collections::HashMap::new()]);
    let ttl = int(&raw(&valkey, &["PTTL", &key]).await);
    assert!((1..=30_000).contains(&ttl), "{ttl}");
}

#[tokio::test]
async fn queues_pop_the_oldest_push_or_time_out() {
    let valkey = connect(5).await;
    let queue = valkey.queue();
    let name = unique("queue");
    assert_eq!(
        queue
            .pop_wait(&name, Duration::from_millis(50))
            .await
            .expect("empty wait"),
        None
    );
    raw(&valkey, &["LPUSH", &name, "first", "second"]).await;
    assert_eq!(
        queue
            .pop_wait(&name, Duration::from_secs(1))
            .await
            .expect("pop"),
        Some("first".to_owned())
    );
    assert_eq!(
        queue
            .pop_wait(&name, Duration::from_secs(1))
            .await
            .expect("pop again"),
        Some("second".to_owned())
    );
}

#[tokio::test]
async fn cancelled_queue_wait_drops_the_connection_instead_of_poisoning_the_slot() {
    let valkey = connect(5).await;
    let queue = valkey.queue();
    let stale = unique("cancelled-queue-stale");
    let fresh = unique("cancelled-queue-fresh");
    assert!(
        tokio::time::timeout(
            Duration::from_millis(50),
            queue.pop_wait(&stale, Duration::from_secs(10)),
        )
        .await
        .is_err()
    );
    raw(&valkey, &["LPUSH", &fresh, "fresh"]).await;
    assert_eq!(
        queue
            .pop_wait(&fresh, Duration::from_secs(1))
            .await
            .expect("pop after cancel"),
        Some("fresh".to_owned())
    );
}

#[tokio::test]
async fn wakeup_signals_push_once_per_guard_window_with_short_ttls() {
    let valkey = connect(5).await;
    let queue: &'static str = unique("wakeup").leak();
    let guard: &'static str = format!("{queue}:guard").leak();
    let signaler = Signaler::new(
        &valkey,
        Channel {
            name: "test_delivery",
            queue,
            guard,
        },
    );
    signaler.signal().await;
    signaler.signal().await;
    assert_eq!(signaler.count(Signal::Sent), 1);
    assert_eq!(signaler.count(Signal::Suppressed), 1);
    assert_eq!(int(&raw(&valkey, &["LLEN", queue]).await), 1);
    let queue_ttl = int(&raw(&valkey, &["TTL", queue]).await);
    let guard_ttl = int(&raw(&valkey, &["TTL", guard]).await);
    assert!((1..=5).contains(&queue_ttl), "{queue_ttl}");
    assert!((1..=3).contains(&guard_ttl), "{guard_ttl}");
    let mut families = hololive_shared::metrics::Families::default();
    signaler.export(&mut families);
    let rendered = String::from_utf8(families.render()).expect("utf-8 exposition");
    assert!(
        rendered.contains(
            r#"hololive_delivery_wakeup_signals_total{channel="test_delivery",result="sent"} 1"#
        ),
        "{rendered}"
    );
}

#[tokio::test]
async fn binary_values_round_trip_with_a_millisecond_ttl() {
    let valkey = connect(5).await;
    let key = unique("bytes");
    let value = [0xff_u8, 0xd8, 0x00, 0x80, 0xfe, b'\n'];

    assert_eq!(valkey.get_bytes(&key).await.expect("missing"), None);
    valkey
        .set_bytes(&key, &value, Duration::from_millis(29_500))
        .await
        .expect("set");

    assert_eq!(
        valkey.get_bytes(&key).await.expect("get"),
        Some(value.to_vec())
    );
    let ttl = raw(&valkey, &["PTTL", &key]).await;
    assert!(
        matches!(ttl, redis::Value::Int(ms) if ms > 29_000 && ms <= 29_500),
        "{ttl:?}"
    );
}

#[tokio::test]
async fn dual_sliding_window_enforces_primary_and_secondary_limits() {
    let valkey = connect(5).await;
    let window = DualSlidingWindow::new(&valkey, &unique("dual")).expect("window");
    let base = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
    let cases = [
        ("m1", "u1", 0_u64, true, 0_u64),
        ("m2", "u1", 100, true, 0),
        ("m3", "u1", 200, false, 9_800),
        ("m4", "u2", 300, true, 0),
        ("m5", "u3", 400, false, 9_600),
        ("m6", "u1", 10_000, true, 0),
    ];
    for (member, user, offset_ms, allowed, retry_ms) in cases {
        let decision = window
            .admit_at(
                DualWindowRequest {
                    member,
                    primary_bucket: "room:1",
                    primary_limit: 3,
                    secondary_bucket: user,
                    secondary_limit: 2,
                    window: Duration::from_secs(10),
                },
                base + Duration::from_millis(offset_ms),
            )
            .await
            .expect(member);
        assert_eq!(
            decision,
            DualWindowDecision {
                allowed,
                retry_after: Duration::from_millis(retry_ms),
            },
            "{member}"
        );
    }
}

#[tokio::test]
async fn dual_sliding_window_fails_closed_on_invalid_inputs() {
    let valkey = connect(5).await;
    assert!(matches!(
        DualSlidingWindow::new(&valkey, "  "),
        Err(Error::Config(_))
    ));
    let window = DualSlidingWindow::new(&valkey, &unique("dual_invalid")).expect("window");
    let err = window
        .admit(DualWindowRequest {
            member: "  ",
            primary_bucket: "room:1",
            primary_limit: 2,
            secondary_bucket: "user:1",
            secondary_limit: 1,
            window: Duration::from_secs(1),
        })
        .await
        .expect_err("empty member must fail");
    assert!(matches!(err, Error::Reply { .. }), "{err:?}");
}
