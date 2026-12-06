use std::time::Duration;

use super::{Interval, IntervalOverflow};
use crate::postgres::tests::support;
use crate::postgres::{Pool, Querier, Statement};

#[test]
fn microseconds_truncate_and_reject_overflow() {
    assert_eq!(Interval(Duration::from_nanos(1_999)).microseconds(), Ok(1));
    assert_eq!(
        Interval(Duration::from_hours(48)).microseconds(),
        Ok(172_800_000_000)
    );
    assert_eq!(
        Interval(Duration::from_micros(u64::MAX)).microseconds(),
        Err(IntervalOverflow)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interval_parameters_round_trip_through_postgres() {
    let pool = Pool::open(&support::server().config(), &support::options())
        .await
        .expect("open pool");
    let lease = pool.acquire().await.expect("lease");
    let statement = Statement::asset(
        "SELECT $1::interval::text, (EXTRACT(EPOCH FROM $1::interval) * 1000000)::bigint",
    );
    for (duration, text, micros) in [
        (Duration::from_hours(48), "48:00:00", 172_800_000_000_i64),
        (Duration::from_mins(3), "00:03:00", 180_000_000),
        (Duration::from_nanos(1_500), "00:00:00.000001", 1),
        (Duration::ZERO, "00:00:00", 0),
    ] {
        let row = lease
            .query_one(&statement, &[&Interval(duration)])
            .await
            .expect("interval round trip");
        assert_eq!(row.get::<_, String>(0), text);
        assert_eq!(row.get::<_, i64>(1), micros);
    }
    let failure = lease
        .query_one(&statement, &[&Interval(Duration::from_micros(u64::MAX))])
        .await
        .expect_err("overflowing interval");
    assert!(failure.to_string().starts_with("postgres: "));
}
