use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use hololive_holodex::Limiter;
use hololive_shared::metrics::Families;
use hololive_valkey::testvalkey;
use hololive_valkey::{SlidingWindow, Valkey};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::super::RateLimit;

const WINDOW: Duration = Duration::from_mins(1);

fn header(reply: &http::Response<Bytes>, name: &str) -> String {
    reply.headers().get(name).map_or_else(String::new, |value| {
        value.to_str().expect("ascii").to_owned()
    })
}

async fn relay_until_reply_loss(listener: &TcpListener, port: u16, armed: &AtomicBool) {
    let (mut client, _) = listener.accept().await.expect("accept");
    let mut upstream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .expect("fixture");
    let (mut requests, mut replies) = client.split();
    let (mut source, mut sink) = upstream.split();
    let downstream = async {
        let mut bytes = [0; 4096];
        loop {
            let n = source.read(&mut bytes).await.expect("TLS read");
            assert_ne!(n, 0);
            if armed.swap(false, Ordering::Relaxed) {
                return;
            }
            replies.write_all(&bytes[..n]).await.expect("TLS write");
        }
    };
    tokio::select! {
        result = tokio::io::copy(&mut requests, &mut sink) => {
            panic!("request relay ended: {result:?}")
        }
        () = downstream => {}
    }
}

fn assert_failures(limit: &RateLimit, expected: u64) {
    let mut families = Families::default();
    limit.export(&mut families);
    let text = String::from_utf8(families.render()).expect("utf8");
    let sample = format!("hololive_admin_rate_limit_check_failures_total {expected}");
    assert!(text.lines().any(|line| line == sample), "{text}");
}

#[tokio::test]
async fn sliding_limit_recovers_lost_replies_and_bounds_persistent_interruption() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind");
    let mut config = testvalkey::service(testvalkey::Service::Api, 11);
    let port = config.port;
    config.port = listener.local_addr().expect("relay").port();
    let armed = AtomicBool::new(false);
    let relay = async {
        for _ in 0..3 {
            relay_until_reply_loss(&listener, port, &armed).await;
        }
        std::future::pending::<()>().await;
    };
    let requests = async {
        let valkey = Valkey::connect(&config).await.expect("valkey");
        let limit = RateLimit::sliding(&valkey);
        let ip = exercise_quota(&valkey, &limit, &armed).await;
        assert_failures(&limit, 0);
        armed.store(true, Ordering::Relaxed);
        let result = tokio::time::timeout(Duration::from_millis(3500), limit.admit(&ip))
            .await
            .expect("three-second check deadline plus scheduling margin");
        let Err(unavailable) = result else {
            panic!("admitted during interruption");
        };
        assert!(!armed.load(Ordering::Relaxed));
        assert_eq!(unavailable.status().as_u16(), 503);
        assert_eq!(header(&unavailable, "retry-after"), "1");
        assert_failures(&limit, 1);
    };
    tokio::select! {
        () = relay => unreachable!(),
        () = requests => {}
    }
}

async fn exercise_quota(valkey: &Valkey, limit: &RateLimit, armed: &AtomicBool) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let ip = format!("192.0.2.{}-{nanos}", nanos % 200);
    for admitted in 1..=60_i64 {
        armed.store(matches!(admitted, 2 | 60), Ordering::Relaxed);
        let Ok(quota) = limit.admit(&ip).await else {
            panic!("request {admitted} was denied");
        };
        assert!(!armed.load(Ordering::Relaxed));
        let mut reply = http::Response::new(Bytes::new());
        quota.stamp(&mut reply);
        assert_eq!(header(&reply, "x-ratelimit-limit"), "60");
        assert_eq!(
            header(&reply, "x-ratelimit-remaining"),
            (60 - admitted).to_string()
        );
    }
    let Err(denied) = limit.admit(&ip).await else {
        panic!("request 61 was admitted");
    };
    assert_eq!(denied.status().as_u16(), 429);
    assert_eq!(header(&denied, "x-ratelimit-remaining"), "0");
    let retry: u64 = header(&denied, "retry-after").parse().expect("retry-after");
    assert!((1..=60).contains(&retry), "{retry}");
    let same = SlidingWindow::new(valkey, "api:holo:ip");
    let seen = same.allow(&ip, 60, WINDOW).await.expect("same bucket");
    assert_eq!((seen.allowed, seen.current), (false, 60));
    let other = SlidingWindow::new(valkey, "api:holo:other");
    let fresh = other.allow(&ip, 60, WINDOW).await.expect("other bucket");
    assert_eq!((fresh.allowed, fresh.current), (true, 1));
    ip
}
