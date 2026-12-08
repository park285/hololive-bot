use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use hololive_shared::holodex::Limiter;
use hololive_shared::testvalkey;
use hololive_shared::valkey::{SlidingWindow, Valkey};

use super::super::RateLimit;

const WINDOW: Duration = Duration::from_mins(1);

fn header(reply: &http::Response<Bytes>, name: &str) -> String {
    reply.headers().get(name).map_or_else(String::new, |value| {
        value.to_str().expect("ascii").to_owned()
    })
}

#[tokio::test]
async fn sliding_limit_uses_the_go_key_prefix_limit_and_window_on_valkey() {
    let valkey = Valkey::connect(&testvalkey::service(testvalkey::Service::Api, 11))
        .await
        .expect("valkey");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let ip = format!("192.0.2.{}-{nanos}", nanos % 200);
    let limit = RateLimit::sliding(&valkey).expect("limiter");
    for admitted in 1..=60_i64 {
        let Ok(quota) = limit.admit(&ip).await else {
            panic!("request {admitted} was denied");
        };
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
    let same = SlidingWindow::new(&valkey, "api:holo:ip").expect("same prefix");
    let seen = same.allow(&ip, 60, WINDOW).await.expect("same bucket");
    assert_eq!((seen.allowed, seen.current), (false, 60));
    let other = SlidingWindow::new(&valkey, "api:holo:other").expect("other prefix");
    let fresh = other.allow(&ip, 60, WINDOW).await.expect("other bucket");
    assert_eq!((fresh.allowed, fresh.current), (true, 1));
}
