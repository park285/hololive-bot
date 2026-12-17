mod dedup;
mod filter;
mod query;
mod reverse;
#[cfg(test)]
mod tests;
mod title;

use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_shared::member;
use hololive_shared::postgres::{self, IsolationLevel, Pool, TxOptions};
use time::macros::offset;
use time::{Date, OffsetDateTime, PrimitiveDateTime, Time};

use crate::officialidentity::Directory;
use crate::scheduleposter::{self, Row, Week};

const QUERY_DEADLINE: Duration = Duration::from_secs(10);
const MINUTE_SECS: i64 = 60;
const FALLBACK_BUCKET_SECS: i64 = 600;

pub const ALLOWED_CHANNELS: [&str; 5] = [
    "UCy9mgxB8pn2C4aNK_MPthDQ",
    "UCSjQDxud2HkAO2DVD3lwxmw",
    "UCROQtXcp2loQEmvpe5rhJzQ",
    "UC8eitCE9Z6EwUCs-VUi1blg",
    "UC6eWCld0KwmyHFbAqK3V-Rw",
];

pub fn is_fallback_allowed(channel_id: &str) -> bool {
    ALLOWED_CHANNELS.contains(&channel_id)
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("query collected schedule streams")]
    Query(#[source] postgres::Error),
    #[error("load member roster for collected schedule")]
    Members(#[source] member::Error),
    #[error("load confirmed posters for collected schedule")]
    Posters(#[source] scheduleposter::Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectedRequest {
    pub channel_id: String,
    pub on: Date,
    pub now: OffsetDateTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectedSchedule {
    pub channel_id: String,
    pub week: Week,
    pub collected_at: OffsetDateTime,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug)]
pub struct Reader {
    pool: Pool,
    directory: Arc<Directory>,
    posters: scheduleposter::Store,
}

impl Reader {
    pub const fn new(
        pool: Pool,
        directory: Arc<Directory>,
        posters: scheduleposter::Store,
    ) -> Self {
        Self {
            pool,
            directory,
            posters,
        }
    }

    pub async fn collected_member_week(
        &self,
        request: &CollectedRequest,
    ) -> Result<Option<CollectedSchedule>, Error> {
        let week = week_bounds(request.on);
        let window = jst_week_window(week);
        let streams = self.load_streams(&request.channel_id, window).await?;
        let roster = self.directory.roster().await.map_err(Error::Members)?;
        let others = self
            .posters
            .other_published_schedules(&request.channel_id, week)
            .await
            .map_err(Error::Posters)?;
        let reverse_collabs =
            reverse::collect_reverse_collabs(&request.channel_id, week, &roster, &others);
        let ctx = dedup::BuildContext {
            target_channel: &request.channel_id,
            now: request.now,
            roster: &roster,
        };
        let (rows, watermark) = dedup::build_schedule_rows(&ctx, streams, reverse_collabs);
        if rows.is_empty() {
            return Ok(None);
        }
        let collected_at = match watermark {
            Some(at) => floor_timestamp(at, MINUTE_SECS),
            None => floor_timestamp(request.now, FALLBACK_BUCKET_SECS),
        };
        Ok(Some(CollectedSchedule {
            channel_id: request.channel_id.clone(),
            week,
            collected_at,
            rows,
        }))
    }

    async fn load_streams(
        &self,
        channel_id: &str,
        window: (OffsetDateTime, OffsetDateTime),
    ) -> Result<Vec<query::RawStream>, Error> {
        let deadline = Instant::now() + QUERY_DEADLINE;
        let mut lease = self
            .pool
            .acquire_until(deadline)
            .await
            .map_err(Error::Query)?;
        let tx = lease
            .transaction_with(TxOptions {
                isolation: Some(IsolationLevel::RepeatableRead),
                read_only: true,
                deferrable: false,
            })
            .await
            .map_err(Error::Query)?;
        let mut streams = match query::load_member_streams(&tx, channel_id, window).await {
            Ok(streams) => streams,
            Err(error) => {
                tx.rollback().await.ok();
                return Err(Error::Query(error));
            }
        };
        let guests = match query::load_guest_streams(&tx, window).await {
            Ok(guests) => guests,
            Err(error) => {
                tx.rollback().await.ok();
                return Err(Error::Query(error));
            }
        };
        tx.commit().await.map_err(Error::Query)?;
        streams.extend(guests);
        Ok(streams)
    }
}

pub fn week_bounds(day: Date) -> Week {
    let from_monday = i64::from(day.weekday().number_days_from_monday());
    let start = day - time::Duration::days(from_monday);
    let end = start + time::Duration::days(6);
    Week::new(start, end).expect("monday through sunday spans 7 days")
}

fn jst_week_window(week: Week) -> (OffsetDateTime, OffsetDateTime) {
    let start = PrimitiveDateTime::new(week.start(), Time::MIDNIGHT).assume_offset(offset!(+9));
    let end_day = week.end() + time::Duration::days(1);
    let end = PrimitiveDateTime::new(end_day, Time::MIDNIGHT).assume_offset(offset!(+9));
    (start, end)
}

fn floor_timestamp(at: OffsetDateTime, quantum_secs: i64) -> OffsetDateTime {
    let secs = at.unix_timestamp();
    let floored = secs - secs.rem_euclid(quantum_secs);
    OffsetDateTime::from_unix_timestamp(floored).unwrap_or(at)
}
