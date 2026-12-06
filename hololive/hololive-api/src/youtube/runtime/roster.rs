use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_shared::postgres::{self, Querier, Row, Statement, Tx};

use crate::youtube::sourceobservation::{
    TIME_FINALIZATION_FIRST_ATTEMPT_DELAY, TIME_FINALIZATION_NEW_WINDOW,
};
use crate::youtube::targetprojection::{
    Error, InputReader, Invalid, LiveCheckVideo, LiveCheckVideoQuery, MAX_INPUT_CHANNEL_COUNT,
    MAX_INPUT_LIVE_CHECK_VIDEO_COUNT, TimeFinalizationVideo,
};
use hololive_shared::postgres::Interval;

const NOTIFICATION_CHANNEL_IDS: Statement =
    Statement::asset(include_str!("queries/notification_channel_ids.sql"));
const OPERATIONAL_CHANNEL_IDS: Statement =
    Statement::asset(include_str!("queries/operational_channel_ids.sql"));
const LIVE_CHECK_VIDEOS: Statement =
    Statement::asset(include_str!("queries/live_check_videos.sql"));
const TIME_FINALIZATION_VIDEOS: Statement =
    Statement::asset(include_str!("queries/time_finalization_videos.sql"));

const MAX_NEW_FINALIZATIONS: i64 = 300;
const MAX_BACKLOG_FINALIZATIONS: i32 = 2000;
const POSTGRES_EPOCH_SECONDS: u64 = 946_684_800;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Roster {
    pub time_finalization_backlog_batch_size: i32,
}

fn query(action: &'static str) -> impl Fn(postgres::Error) -> Error {
    move |source| Error::Query { action, source }
}

fn column<'a, T: postgres::FromSql<'a>>(
    row: &'a Row,
    index: usize,
    action: &'static str,
) -> Result<T, Error> {
    row.try_get(index)
        .map_err(|source| query(action)(postgres::Error::Db(source)))
}

fn limit(count: usize) -> i64 {
    i64::try_from(count + 1).unwrap_or(i64::MAX)
}

async fn channel_ids(
    tx: &Tx<'_>,
    statement: &Statement,
    label: &'static str,
    action: &'static str,
) -> Result<Vec<String>, Error> {
    let rows = tx
        .query(statement, &[&limit(MAX_INPUT_CHANNEL_COUNT)])
        .await
        .map_err(query(action))?;
    let ids = rows
        .iter()
        .map(|row| column::<String>(row, 0, action))
        .collect::<Result<Vec<_>, _>>()?;
    if ids.len() > MAX_INPUT_CHANNEL_COUNT {
        return Err(Invalid::ChannelCount(label).into());
    }
    Ok(ids)
}

impl InputReader for Roster {
    async fn notification_channel_ids(&self, tx: &Tx<'_>) -> Result<Vec<String>, Error> {
        channel_ids(
            tx,
            &NOTIFICATION_CHANNEL_IDS,
            "notification",
            "load notification channels",
        )
        .await
    }

    async fn operational_channel_ids(&self, tx: &Tx<'_>) -> Result<Vec<String>, Error> {
        channel_ids(
            tx,
            &OPERATIONAL_CHANNEL_IDS,
            "operational",
            "load operational channels",
        )
        .await
    }

    async fn live_check_videos(
        &self,
        tx: &Tx<'_>,
        query_input: &LiveCheckVideoQuery,
    ) -> Result<Vec<LiveCheckVideo>, Error> {
        const ACTION: &str = "load live check videos";
        if query_input.freshness_budget.is_zero() {
            return Err(Invalid::FreshnessBudget.into());
        }
        if query_input.operational_channel_ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = tx
            .query(
                &LIVE_CHECK_VIDEOS,
                &[
                    &query_input.operational_channel_ids,
                    &limit(MAX_INPUT_LIVE_CHECK_VIDEO_COUNT),
                ],
            )
            .await
            .map_err(query(ACTION))?;
        let budget = query_input.freshness_budget;
        let videos = rows
            .iter()
            .map(|row| live_check_video(row, budget))
            .collect::<Result<Vec<_>, _>>()?;
        if videos.len() > MAX_INPUT_LIVE_CHECK_VIDEO_COUNT {
            return Err(Invalid::LiveCheckVideoCount.into());
        }
        Ok(videos)
    }

    async fn time_finalization_videos(
        &self,
        tx: &Tx<'_>,
    ) -> Result<Vec<TimeFinalizationVideo>, Error> {
        const ACTION: &str = "load time finalization videos";
        let window = Interval(TIME_FINALIZATION_NEW_WINDOW);
        let delay = Interval(TIME_FINALIZATION_FIRST_ATTEMPT_DELAY);
        let rows = tx
            .query(
                &TIME_FINALIZATION_VIDEOS,
                &[
                    &self.time_finalization_backlog_batch_size,
                    &MAX_NEW_FINALIZATIONS,
                    &MAX_BACKLOG_FINALIZATIONS,
                    &window,
                    &delay,
                ],
            )
            .await
            .map_err(query(ACTION))?;
        rows.iter()
            .map(|row| {
                Ok(TimeFinalizationVideo {
                    video_id: column(row, 0, ACTION)?,
                    channel_id: column(row, 1, ACTION)?,
                    not_before: column(row, 2, ACTION)?,
                })
            })
            .collect()
    }
}

fn live_check_video(row: &Row, budget: Duration) -> Result<LiveCheckVideo, Error> {
    const ACTION: &str = "scan live check video";
    let freshness = Freshness {
        as_of: column(row, 3, ACTION)?,
        positive: (column(row, 4, ACTION)?, column(row, 5, ACTION)?),
        availability: (column(row, 6, ACTION)?, column(row, 7, ACTION)?),
    };
    let since: Option<SystemTime> = column(row, 8, ACTION)?;
    Ok(LiveCheckVideo {
        video_id: column(row, 0, ACTION)?,
        channel_id: column(row, 1, ACTION)?,
        is_upcoming: column(row, 2, ACTION)?,
        not_before: freshness.not_before(budget),
        unresolvable_for: unresolvable_for(freshness.as_of, since),
    })
}

type Evidence = (Option<SystemTime>, Option<SystemTime>);

pub(super) struct Freshness {
    pub(super) as_of: SystemTime,
    pub(super) positive: Evidence,
    pub(super) availability: Evidence,
}

impl Freshness {
    pub(super) fn not_before(&self, budget: Duration) -> Option<SystemTime> {
        let budget = truncate_millis(budget);
        let positive = deadline(self.as_of, self.positive, budget);
        let availability = deadline(self.as_of, self.availability, budget);
        positive.max(availability)
    }
}

fn truncate_millis(budget: Duration) -> Duration {
    let millis = u64::try_from(budget.as_millis()).unwrap_or(u64::MAX);
    Duration::from_millis(millis)
}

fn deadline(as_of: SystemTime, evidence: Evidence, budget: Duration) -> Option<SystemTime> {
    let (Some(effective), Some(observed)) = (finite(evidence.0), finite(evidence.1)) else {
        return None;
    };
    if effective > as_of || observed > as_of {
        return None;
    }
    effective.min(observed).checked_add(budget)
}

pub(super) fn unresolvable_for(as_of: SystemTime, since: Option<SystemTime>) -> Duration {
    since
        .and_then(|since| as_of.duration_since(since).ok())
        .unwrap_or_default()
}

fn finite(value: Option<SystemTime>) -> Option<SystemTime> {
    let epoch = UNIX_EPOCH + Duration::from_secs(POSTGRES_EPOCH_SECONDS);
    let extreme = Duration::from_micros(i64::MAX.unsigned_abs());
    let infinite = |at: SystemTime| {
        Some(at) == epoch.checked_add(extreme)
            || Some(at) == epoch.checked_sub(extreme + Duration::from_micros(1))
    };
    value.filter(|at| !infinite(*at))
}
