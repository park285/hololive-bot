use std::time::Instant;

use hololive_alarm_core::ledger::{Delivery, PublishCounts, PublishError, Publisher};
use hololive_alarm_core::payload::{Celebration, DeliveryContext, Event};
use hololive_db::postgres::{self, Pool, Querier, Row, Statement};
use hololive_model::contracts::alarm::CelebrationKind;
use thiserror::Error;
use time::{Date, Duration, Month, OffsetDateTime, Time, UtcOffset};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;

const BIRTHDAYS: Statement = Statement::asset(include_str!("celebration/queries/birthdays.sql"));
const ANNIVERSARIES: Statement =
    Statement::asset(include_str!("celebration/queries/anniversaries.sql"));
const ROOMS: Statement = Statement::asset(include_str!("celebration/queries/rooms.sql"));
const STORE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);
const SAME_DAY_GRACE: Duration = Duration::HOUR;
const RETRY_DELAY: Duration = Duration::minutes(5);
const KST_SECONDS: i32 = 9 * 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: i64,
    pub channel_id: String,
    pub display_name: String,
    pub photo: String,
    pub birthday: Option<Date>,
    pub debut: Option<Date>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Due {
    pub celebrations: Vec<Celebration>,
    pub rooms: Vec<String>,
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("celebration: {0}")]
    Db(#[from] postgres::Error),
    #[error("celebration: unreadable member date {0:?}")]
    Date(String),
    #[error("celebration: {0}")]
    Publish(#[source] Box<PublishError>),
}

pub fn kst() -> UtcOffset {
    UtcOffset::from_whole_seconds(KST_SECONDS).expect("KST is a valid UTC offset")
}

#[derive(Clone, Copy, Debug)]
pub struct Schedule {
    at: Time,
    last: Option<OffsetDateTime>,
    retry: Duration,
}

impl Schedule {
    pub fn new(hour: u8) -> Option<Self> {
        let at = Time::from_hms(hour, 0, 0).ok()?;
        Some(Self {
            at,
            last: None,
            retry: RETRY_DELAY,
        })
    }

    pub fn next(&mut self, now: OffsetDateTime) -> OffsetDateTime {
        let at = match self.last {
            None => first_run_at(now, self.at),
            Some(last) if now <= last => next_run_at(last + Duration::NANOSECOND, self.at),
            Some(_) => next_run_at(now, self.at),
        };
        self.last = Some(at);
        at
    }

    pub fn retry_at(&self, now: OffsetDateTime, on: Date) -> Option<OffsetDateTime> {
        let at = now + self.retry;
        (at.to_offset(kst()).date() == on).then_some(at)
    }
}

fn today_at(now: OffsetDateTime, at: Time) -> OffsetDateTime {
    now.to_offset(kst()).replace_time(at)
}

pub fn next_run_at(now: OffsetDateTime, at: Time) -> OffsetDateTime {
    let today = today_at(now, at);
    if now > today {
        today + Duration::DAY
    } else {
        today
    }
}

pub fn first_run_at(now: OffsetDateTime, at: Time) -> OffsetDateTime {
    let today = today_at(now, at);
    if now > today && now <= today + SAME_DAY_GRACE {
        today
    } else {
        next_run_at(now, at)
    }
}

pub fn birthday_ordinal(birthday: Date, debut: Option<Date>, year: i32) -> i64 {
    let Some(debut) = debut.filter(|_| year > 0) else {
        return 0;
    };
    let before_debut =
        (birthday.month() as u8, birthday.day()) < (debut.month() as u8, debut.day());
    let first = debut.year() + i32::from(before_debut);
    if year < first {
        0
    } else {
        i64::from(year - first + 1)
    }
}

const fn leap(year: i32) -> bool {
    year % 400 == 0 || (year % 4 == 0 && year % 100 != 0)
}

pub fn celebrations(birthdays: &[Member], anniversaries: &[Member], on: Date) -> Vec<Celebration> {
    let date = format!("{:04}-{:02}-{:02}", on.year(), on.month() as u8, on.day());
    let celebration = |member: &Member, kind| Celebration {
        kind,
        member_id: member.id,
        member_name: member.display_name.clone(),
        channel_id: member.channel_id.clone(),
        photo: member.photo.clone(),
        ordinal: 0,
        years: 0,
        date: date.clone(),
    };
    let born = birthdays.iter().map(|member| Celebration {
        ordinal: member.birthday.map_or(0, |birthday| {
            birthday_ordinal(birthday, member.debut, on.year())
        }),
        ..celebration(member, CelebrationKind::Birthday)
    });
    let debuted = anniversaries.iter().filter_map(|member| {
        let years = on.year() - member.debut?.year();
        (years > 0).then(|| Celebration {
            years: i64::from(years),
            ..celebration(member, CelebrationKind::Anniversary)
        })
    });
    born.chain(debuted).collect()
}

pub async fn due(pool: &Pool, on: Date) -> Result<Due, Error> {
    let lease = pool.acquire_until(Instant::now() + STORE_DEADLINE).await?;
    let (month, day, year) = (i32::from(on.month() as u8), i32::from(on.day()), on.year());
    let leap_day = on.month() == Month::February && on.day() == 28 && !leap(year);
    let birthdays = members(&lease.query(&BIRTHDAYS, &[&month, &day, &leap_day]).await?)?;
    let anniversaries = members(
        &lease
            .query(&ANNIVERSARIES, &[&month, &day, &year, &leap_day])
            .await?,
    )?;
    let celebrations = celebrations(&birthdays, &anniversaries, on);
    if celebrations.is_empty() {
        return Ok(Due::default());
    }
    let rooms = lease
        .query(&ROOMS, &[])
        .await?
        .iter()
        .map(|row| text(row, 0))
        .collect::<Result<Vec<_>, _>>()?;
    if rooms.is_empty() {
        return Ok(Due::default());
    }
    Ok(Due {
        celebrations,
        rooms,
    })
}

fn members(rows: &[Row]) -> Result<Vec<Member>, Error> {
    rows.iter().map(member).collect()
}

fn member(row: &Row) -> Result<Member, Error> {
    Ok(Member {
        id: row.try_get(0).map_err(postgres::Error::Db)?,
        channel_id: text(row, 1)?,
        display_name: text(row, 2)?,
        photo: text(row, 3)?,
        birthday: date(row, 4)?,
        debut: date(row, 5)?,
    })
}

fn text(row: &Row, index: usize) -> Result<String, Error> {
    Ok(row.try_get(index).map_err(postgres::Error::Db)?)
}

fn date(row: &Row, index: usize) -> Result<Option<Date>, Error> {
    let raw: Option<String> = row.try_get(index).map_err(postgres::Error::Db)?;
    raw.map(|raw| parse_date(&raw).ok_or(Error::Date(raw)))
        .transpose()
}

fn parse_date(raw: &str) -> Option<Date> {
    let mut parts = raw.splitn(3, '-');
    let year = parts.next()?.parse().ok()?;
    let month = Month::try_from(parts.next()?.parse::<u8>().ok()?).ok()?;
    let day = parts.next()?.parse().ok()?;
    Date::from_calendar_date(year, month, day).ok()
}

impl Due {
    pub fn deliveries(&self) -> Vec<Delivery> {
        self.celebrations
            .iter()
            .flat_map(|celebration| {
                self.rooms.iter().map(|room| Delivery {
                    room_id: room.clone(),
                    event: Event::Celebration(celebration.clone()),
                    context: DeliveryContext::default(),
                    claim_keys: Vec::new(),
                })
            })
            .collect()
    }

    fn members(&self, kind: CelebrationKind) -> usize {
        self.celebrations
            .iter()
            .filter(|celebration| celebration.kind == kind)
            .count()
    }
}

pub async fn celebrate(
    pool: &Pool,
    publisher: &Publisher,
    on: Date,
) -> Result<PublishCounts, Error> {
    let due = due(pool, on).await?;
    let deliveries = due.deliveries();
    if deliveries.is_empty() {
        return Ok(PublishCounts::default());
    }
    let counts = publisher
        .publish(&deliveries)
        .await
        .map_err(Error::Publish)?
        .counts;
    tracing::info!(
        birthday_members = due.members(CelebrationKind::Birthday),
        anniversary_members = due.members(CelebrationKind::Anniversary),
        rooms = due.rooms.len(),
        envelopes = deliveries.len(),
        inserted_events = counts.inserted_events,
        inserted_deliveries = counts.inserted_deliveries,
        duplicate_events = counts.duplicate_events,
        "celebration runner published"
    );
    Ok(counts)
}

#[derive(Debug, PartialEq, Eq)]
enum Cycle {
    Cancelled,
    Published,
    Failed,
}

async fn run_cycle(
    pool: &Pool,
    publisher: &Publisher,
    on: Date,
    token: &CancellationToken,
) -> Cycle {
    tokio::select! {
        biased;
        () = token.cancelled() => Cycle::Cancelled,
        result = celebrate(pool, publisher, on) => match result {
            Ok(_) => Cycle::Published,
            Err(error) => {
                tracing::warn!(%error, "celebration runner failed");
                Cycle::Failed
            }
        }
    }
}

async fn wait_until(at: OffsetDateTime, token: &CancellationToken) -> bool {
    let wait = std::time::Duration::try_from(at - OffsetDateTime::now_utc()).unwrap_or_default();
    tokio::select! {
        () = token.cancelled() => false,
        () = tokio::time::sleep(wait) => true,
    }
}

pub async fn run(
    pool: Pool,
    publisher: Publisher,
    mut schedule: Schedule,
    token: CancellationToken,
) {
    let mut at = schedule.next(OffsetDateTime::now_utc());
    while wait_until(at, &token).await {
        let on = at.to_offset(kst()).date();
        let retry = match run_cycle(&pool, &publisher, on, &token).await {
            Cycle::Cancelled => return,
            Cycle::Published => None,
            Cycle::Failed => schedule.retry_at(OffsetDateTime::now_utc(), on),
        };
        at = retry.unwrap_or_else(|| schedule.next(OffsetDateTime::now_utc()));
    }
}
