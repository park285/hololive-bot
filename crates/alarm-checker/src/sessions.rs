use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime};

use hololive_alarm_core::payload::{Channel, Stream};
use hololive_db::postgres::{self, FromSql, Lease, Pool, Querier, Row, Statement};
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

use super::{
    error::{Error, db},
    work::unique,
};

#[cfg(test)]
mod tests;

const LIVE: &str = "LIVE";
const UPCOMING: &str = "UPCOMING";
const SENT: &str = "sent";
const LIVE_CATCHUP: &str = "live_catchup";
const TERMINAL_FAILED: [&str; 3] = ["dlq", "quarantined", "cancelled"];
const DEFAULT_TITLE: &str = "YouTube 라이브";
const WATCH_URL: &str = "https://youtube.com/watch?v=";
const RECENT_WINDOW: time::Duration = time::Duration::minutes(15);
const UPCOMING_LOOKAHEAD: time::Duration = time::Duration::minutes(30);
const LOAD_DEADLINE: Duration = Duration::from_secs(10);

const SESSIONS: Statement =
    Statement::asset(include_str!("queries/query_persisted_recent_sessions.sql"));
const LIVE_CHANNELS: Statement =
    Statement::asset(include_str!("queries/load_recent_live_channel_ids.sql"));
const PREMIERES: Statement =
    Statement::asset(include_str!("queries/load_confirmed_premiere_ids.sql"));
const COLLABO: Statement = Statement::asset(include_str!(
    "queries/load_official_collabo_talent_names.sql"
));
const DISPATCHED: Statement =
    Statement::asset(include_str!("queries/recently_dispatched_stream_ids.sql"));
const SETTLED: Statement = Statement::asset(include_str!(
    "queries/query_recently_settled_live_stream_rooms.sql"
));

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub stream: Stream,
    pub observed_at: Option<OffsetDateTime>,
    pub first_seen: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settlements {
    pub sent: HashMap<String, HashSet<String>>,
    pub failed: HashMap<String, HashSet<String>>,
}

pub type Windows = BTreeMap<String, OffsetDateTime>;

fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, Error> {
    row.try_get(index).map_err(|error| Error::Db {
        operation: "decode persisted live session row",
        source: postgres::Error::Db(error),
    })
}

fn moment(row: &Row, index: usize) -> Result<Option<OffsetDateTime>, Error> {
    Ok(column::<Option<SystemTime>>(row, index)?.map(OffsetDateTime::from))
}

fn trimmed(row: &Row, index: usize) -> Result<&str, Error> {
    Ok(column::<Option<&str>>(row, index)?
        .unwrap_or_default()
        .trim())
}

fn stream_ids(rows: &[Row]) -> Result<HashSet<String>, Error> {
    let mut ids = HashSet::with_capacity(rows.len());
    for row in rows {
        let id = trimmed(row, 0)?;
        if !id.is_empty() {
            ids.insert(id.to_owned());
        }
    }
    Ok(ids)
}

fn status(label: &str) -> Option<&'static str> {
    match label {
        LIVE => Some("live"),
        UPCOMING => Some("upcoming"),
        _ => None,
    }
}

fn session(row: &Row) -> Result<Option<Session>, Error> {
    let video = trimmed(row, 0)?;
    let channel = trimmed(row, 1)?;
    let label: &str = column(row, 2)?;
    let Some(state) = status(label).filter(|_| !video.is_empty() && !channel.is_empty()) else {
        return Ok(None);
    };
    let title = trimmed(row, 3)?;
    let stream = Stream {
        title: if title.is_empty() {
            DEFAULT_TITLE
        } else {
            title
        }
        .to_owned(),
        link: format!("{WATCH_URL}{video}"),
        channel_name: channel.to_owned(),
        status: state.to_owned(),
        start_scheduled: moment(row, 4)?.and_then(Timestamp::new),
        start_actual: moment(row, 5)?.and_then(Timestamp::new),
        topic_id: trimmed(row, 8)?.to_owned(),
        thumbnail: trimmed(row, 9)?.to_owned(),
        is_premiere: column::<Option<bool>>(row, 10)?.unwrap_or(false),
        channel: Some(Channel {
            id: channel.to_owned(),
            name: channel.to_owned(),
            ..Channel::default()
        }),
        channel_id: channel.to_owned(),
        id: video.to_owned(),
        ..Stream::default()
    };
    let observed = if label == LIVE { 11 } else { 12 };
    Ok(Some(Session {
        stream,
        observed_at: moment(row, observed)?,
        first_seen: moment(row, 7)?,
    }))
}

fn sorted(windows: &Windows) -> (Vec<&str>, Vec<SystemTime>) {
    windows
        .iter()
        .filter(|(stream, _)| !stream.is_empty())
        .map(|(stream, since)| (stream.as_str(), SystemTime::from(*since)))
        .unzip()
}

#[derive(Clone, Debug)]
pub struct Sessions {
    pool: Pool,
}

impl Sessions {
    pub const fn new(pool: Pool) -> Self {
        Self { pool }
    }

    async fn lease(&self) -> Result<Lease, Error> {
        self.pool
            .acquire_until(Instant::now() + LOAD_DEADLINE)
            .await
            .map_err(db("acquire persisted live session lease"))
    }

    pub async fn recent(
        &self,
        channels: &[String],
        now: OffsetDateTime,
    ) -> Result<Vec<Session>, Error> {
        let channels: Vec<_> = unique(channels.iter().map(String::as_str)).collect();
        if channels.is_empty() {
            return Ok(Vec::new());
        }
        let since = SystemTime::from(now - RECENT_WINDOW);
        let until = SystemTime::from(now + UPCOMING_LOOKAHEAD);
        let now = SystemTime::from(now);
        let lease = self.lease().await?;
        let rows = lease
            .query(
                &SESSIONS,
                &[&channels, &LIVE, &since, &UPCOMING, &now, &until, &since],
            )
            .await
            .map_err(db("query persisted recent sessions"))?;
        let mut sessions = Vec::with_capacity(rows.len());
        for row in &rows {
            sessions.extend(session(row)?);
        }
        attach_collabo(&lease, &mut sessions).await?;
        Ok(sessions)
    }

    pub async fn live_channels(
        &self,
        channels: &[String],
        now: OffsetDateTime,
    ) -> Result<Vec<String>, Error> {
        let channels: Vec<_> = unique(channels.iter().map(String::as_str)).collect();
        if channels.is_empty() {
            return Ok(Vec::new());
        }
        let since = SystemTime::from(now - RECENT_WINDOW);
        let now = SystemTime::from(now);
        let rows = self
            .lease()
            .await?
            .query(&LIVE_CHANNELS, &[&channels, &LIVE, &since, &now])
            .await
            .map_err(db("load persisted live channel ids"))?;
        let ids: Result<Vec<_>, Error> = rows.iter().map(|row| trimmed(row, 0)).collect();
        Ok(unique(ids?).map(str::to_owned).collect())
    }

    pub async fn premieres(&self, ids: &[String]) -> Result<HashSet<String>, Error> {
        let ids: Vec<_> = unique(ids.iter().map(String::as_str)).collect();
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let rows = self
            .lease()
            .await?
            .query(&PREMIERES, &[&ids])
            .await
            .map_err(db("load confirmed premiere ids"))?;
        stream_ids(&rows)
    }

    pub async fn dispatched(&self, windows: &Windows) -> Result<HashSet<String>, Error> {
        let (streams, sinces) = sorted(windows);
        if streams.is_empty() {
            return Ok(HashSet::new());
        }
        let rows = self
            .lease()
            .await?
            .query(&DISPATCHED, &[&LIVE, &streams, &sinces])
            .await
            .map_err(db("pg dispatch evidence"))?;
        stream_ids(&rows)
    }

    pub async fn settled(&self, windows: &Windows) -> Result<Settlements, Error> {
        let (streams, sinces) = sorted(windows);
        if streams.is_empty() {
            return Ok(Settlements::default());
        }
        let failed = TERMINAL_FAILED.as_slice();
        let rows = self
            .lease()
            .await?
            .query(
                &SETTLED,
                &[&LIVE, &streams, &SENT, &sinces, &failed, &LIVE_CATCHUP],
            )
            .await
            .map_err(db("pg settled delivery evidence"))?;
        let mut settlements = Settlements::default();
        for row in &rows {
            let (stream, room) = (trimmed(row, 0)?, trimmed(row, 1)?);
            let target = if column::<bool>(row, 2)? {
                &mut settlements.sent
            } else {
                &mut settlements.failed
            };
            if !stream.is_empty() && !room.is_empty() {
                target
                    .entry(stream.to_owned())
                    .or_default()
                    .insert(room.to_owned());
            }
        }
        Ok(settlements)
    }
}

async fn attach_collabo(lease: &Lease, sessions: &mut [Session]) -> Result<(), Error> {
    let ids: Vec<_> = unique(sessions.iter().map(|session| session.stream.id.as_str())).collect();
    if ids.is_empty() {
        return Ok(());
    }
    let rows = lease
        .query(&COLLABO, &[&ids])
        .await
        .map_err(db("load official collabo talent names"))?;
    let mut names: HashMap<&str, Vec<String>> = HashMap::with_capacity(rows.len());
    for row in &rows {
        let video = trimmed(row, 0)?;
        if !video.is_empty() {
            names.insert(video, column(row, 1)?);
        }
    }
    for session in sessions {
        if let Some(found) = names.get(session.stream.id.as_str()) {
            session.stream.collabo_talent_names.clone_from(found);
        }
    }
    Ok(())
}
