use hololive_dbtest::TestDatabase;
use hololive_shared::postgres::{Querier, Statement};
use time::{Date, Duration, Month, OffsetDateTime, PrimitiveDateTime, Time};

const MIDNIGHT: Time = Time::MIDNIGHT;

use super::{
    Member, Schedule, birthday_ordinal, celebrate, celebrations, due, first_run_at, kst,
    next_run_at, run, run_cycle,
};
use hololive_shared::contracts::alarm::CelebrationKind;
use tokio_util::sync::CancellationToken;

use crate::dispatch::payload::Celebration;
use crate::ledger::{Publisher, Store};

fn day(year: i32, month: Month, day: u8) -> Date {
    Date::from_calendar_date(year, month, day).expect("calendar date")
}

fn at(date: Date, hour: u8, minute: u8) -> OffsetDateTime {
    let time = Time::from_hms(hour, minute, 0).expect("wall time");
    PrimitiveDateTime::new(date, time).assume_offset(kst())
}

fn member(display_name: &str, birthday: Option<Date>, debut: Option<Date>) -> Member {
    Member {
        id: 7,
        channel_id: "UC_a".to_owned(),
        display_name: display_name.to_owned(),
        photo: "https://example.com/a.jpg".to_owned(),
        birthday,
        debut,
    }
}

#[test]
fn the_next_run_is_the_coming_check_hour_in_kst() {
    let may_26 = day(2026, Month::May, 26);
    assert_eq!(
        next_run_at(at(day(2026, Month::May, 25), 23, 50), MIDNIGHT),
        at(may_26, 0, 0)
    );
    assert_eq!(next_run_at(at(may_26, 0, 0), MIDNIGHT), at(may_26, 0, 0));
    let utc_evening = at(day(2026, Month::May, 25), 23, 50).to_offset(time::UtcOffset::UTC);
    assert_eq!(next_run_at(utc_evening, MIDNIGHT), at(may_26, 0, 0));
}

#[test]
fn a_restart_within_the_grace_hour_runs_today() {
    let may_26 = day(2026, Month::May, 26);
    assert_eq!(first_run_at(at(may_26, 0, 1), MIDNIGHT), at(may_26, 0, 0));
    assert_eq!(first_run_at(at(may_26, 1, 0), MIDNIGHT), at(may_26, 0, 0));
    let late = at(may_26, 2, 30);
    let next = first_run_at(late, MIDNIGHT);
    assert_eq!(next, at(day(2026, Month::May, 27), 0, 0));
    assert_eq!(next - late, Duration::hours(21) + Duration::minutes(30));
}

#[test]
fn the_schedule_advances_a_day_after_each_run_even_when_woken_late() {
    let mut schedule = Schedule::new(0).expect("midnight");
    let first = schedule.next(at(day(2026, Month::May, 25), 23, 50));
    assert_eq!(first, at(day(2026, Month::May, 26), 0, 0));
    assert_eq!(schedule.next(first), at(day(2026, Month::May, 27), 0, 0));
    let mut late = Schedule::new(0).expect("midnight");
    let scheduled = late.next(at(day(2026, Month::May, 25), 23, 50));
    let woke = at(day(2026, Month::May, 26), 1, 5);
    assert_eq!(scheduled.date(), day(2026, Month::May, 26));
    assert_eq!(late.next(woke), at(day(2026, Month::May, 27), 0, 0));
}

#[test]
fn birthday_ordinals_count_birthdays_since_debut() {
    let cases = [
        (
            day(2024, Month::May, 29),
            Some(day(2024, Month::November, 9)),
            2026,
            2,
        ),
        (
            day(2020, Month::February, 29),
            Some(day(2021, Month::August, 23)),
            2028,
            2,
        ),
        (
            day(2000, Month::May, 26),
            Some(day(2020, Month::May, 26)),
            2026,
            7,
        ),
        (
            day(2000, Month::May, 26),
            Some(day(2027, Month::January, 1)),
            2026,
            0,
        ),
        (day(2000, Month::May, 26), None, 2026, 0),
        (
            day(2000, Month::February, 29),
            Some(day(2024, Month::March, 1)),
            2027,
            0,
        ),
    ];
    for (birthday, debut, year, ordinal) in cases {
        assert_eq!(
            birthday_ordinal(birthday, debut, year),
            ordinal,
            "{birthday} {debut:?} {year}"
        );
    }
}

#[test]
fn celebrations_carry_the_member_and_the_kst_date() {
    let on = day(2026, Month::September, 1);
    let born = member("후부키", None, None);
    let debuted = member("토키노 소라", None, Some(day(2019, Month::September, 1)));
    let same_year = member("Same Year", None, Some(day(2026, Month::January, 1)));
    let undated = member("No Debut", None, None);
    let found = celebrations(&[born], &[debuted, same_year, undated], on);
    let expected = |kind, member_name: &str, years| Celebration {
        kind,
        member_id: 7,
        member_name: member_name.to_owned(),
        channel_id: "UC_a".to_owned(),
        photo: "https://example.com/a.jpg".to_owned(),
        ordinal: 0,
        years,
        date: "2026-09-01".to_owned(),
    };
    assert_eq!(
        found,
        [
            expected(CelebrationKind::Birthday, "후부키", 0),
            expected(CelebrationKind::Anniversary, "토키노 소라", 7),
        ]
    );
}

const SEED: Statement = Statement::asset(
    "INSERT INTO members (slug, channel_id, english_name, korean_name, short_korean_name, photo, org, sync_source, birthday, debut_date, status, is_graduated)
     VALUES ('a', 'UC_a', 'Alpha', '알파', '', NULL, 'Hololive', 'manual', DATE '2001-09-01', DATE '2020-03-04', 'active', false),
            ('b', NULL, 'Beta', NULL, '베', 'p.jpg', 'Hololive', 'manual', NULL, DATE '2019-09-01', 'active', false),
            ('c', 'UC_c', 'Gamma', NULL, NULL, NULL, 'Hololive', 'manual', DATE '1999-09-01', DATE '2026-09-01', 'graduated', true)",
);
const ROOM: Statement = Statement::asset(
    "INSERT INTO alarms (room_id, user_id, channel_id) VALUES ('room-b', 'u1', 'UC_a'), ('room-a', 'u2', 'UC_a'), ('room-b', 'u3', 'UC_c')",
);

#[tokio::test]
async fn due_reads_active_members_and_every_subscribed_room() {
    let db = TestDatabase::new().await;
    let admin = db.open_pool().await;
    let lease = admin.acquire().await.expect("admin lease");
    lease.execute(&SEED, &[]).await.expect("seed members");
    let pool = db.open_role_pool("hololive_alarm_worker").await;
    let on = day(2026, Month::September, 1);
    assert_eq!(
        due(&pool, on).await.expect("no rooms yet").rooms,
        Vec::<String>::new()
    );
    lease.execute(&ROOM, &[]).await.expect("seed rooms");
    let found = due(&pool, on).await.expect("due celebrations");
    assert_eq!(found.rooms, ["room-a", "room-b"]);
    let names: Vec<_> = found
        .celebrations
        .iter()
        .map(|celebration| {
            (
                celebration.kind,
                celebration.member_name.as_str(),
                celebration.ordinal,
                celebration.years,
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            (CelebrationKind::Birthday, "알파", 7, 0),
            (CelebrationKind::Anniversary, "베", 0, 7),
        ]
    );
    assert_eq!(found.celebrations[1].channel_id, "");
    assert_eq!(found.celebrations[1].photo, "p.jpg");
}

#[tokio::test]
async fn celebrations_publish_one_delivery_per_member_and_room_once() {
    let db = TestDatabase::new().await;
    let admin = db.open_pool().await;
    let lease = admin.acquire().await.expect("admin lease");
    lease.execute(&SEED, &[]).await.expect("seed members");
    lease.execute(&ROOM, &[]).await.expect("seed rooms");
    let pool = db.open_role_pool("hololive_alarm_worker").await;
    let ledger = Publisher::new(Store::new(pool.clone()), std::sync::Arc::default(), 1000);
    let on = day(2026, Month::September, 1);
    let first = celebrate(&pool, &ledger, on).await.expect("celebrate");
    assert_eq!((first.inserted_events, first.inserted_deliveries), (2, 4));
    let again = celebrate(&pool, &ledger, on)
        .await
        .expect("celebrate again");
    assert_eq!((again.inserted_deliveries, again.duplicate_events), (0, 2));
    let quiet = celebrate(&pool, &ledger, day(2026, Month::March, 3))
        .await
        .expect("no celebrations");
    assert_eq!(quiet.requested_deliveries, 0);
}

#[tokio::test]
async fn run_cycle_and_run_stop_when_cancelled() {
    let db = TestDatabase::new().await;
    let admin = db.open_pool().await;
    let lease = admin.acquire().await.expect("admin lease");
    lease.execute(&SEED, &[]).await.expect("seed members");
    lease.execute(&ROOM, &[]).await.expect("seed rooms");
    let pool = db.open_role_pool("hololive_alarm_worker").await;
    let ledger = Publisher::new(Store::new(pool.clone()), std::sync::Arc::default(), 1000);
    let on = day(2026, Month::September, 1);

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(!run_cycle(&pool, &ledger, on, &cancelled).await);

    let live = CancellationToken::new();
    let stop = live.clone();
    let task = tokio::spawn(run(pool, ledger, Schedule::new(0).expect("midnight"), live));
    tokio::task::yield_now().await;
    stop.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(2), task)
        .await
        .expect("run stops promptly on cancellation")
        .expect("run task finished");
}
