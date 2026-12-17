use hololive_shared::postgres::{Error as PgError, Querier, Row as PgRow, Statement};
use time::{Duration, OffsetDateTime};

const MEMBER_STREAMS: Statement = Statement::asset(include_str!("queries/member_streams.sql"));
const GUEST_STREAMS: Statement = Statement::asset(include_str!("queries/guest_streams.sql"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StreamStatus {
    Upcoming,
    Live,
    Ended,
}

impl StreamStatus {
    fn parse(raw: &str) -> Self {
        match raw {
            "LIVE" => Self::Live,
            "ENDED" => Self::Ended,
            _ => Self::Upcoming,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RawStream {
    pub(super) video_id: String,
    pub(super) host_channel_id: String,
    pub(super) provider: String,
    pub(super) from_session: bool,
    pub(super) status: StreamStatus,
    pub(super) title: String,
    pub(super) starts_at: OffsetDateTime,
    pub(super) started_at: Option<OffsetDateTime>,
    pub(super) ended_at: Option<OffsetDateTime>,
    pub(super) topic_id: String,
    pub(super) is_premiere: Option<bool>,
    pub(super) availability: Option<String>,
    pub(super) is_short: bool,
    pub(super) broadcast_type: Option<String>,
    pub(super) collabo_talent_names: Vec<String>,
    pub(super) observed_at: Option<OffsetDateTime>,
    pub(super) end_reason: Option<String>,
    pub(super) scheduled_at: Option<OffsetDateTime>,
}

impl RawStream {
    pub(super) fn start_gap(&self, at: OffsetDateTime) -> Duration {
        start_gap(self.starts_at, self.scheduled_at, at)
    }
}

pub(super) fn start_gap(
    starts_at: OffsetDateTime,
    scheduled_at: Option<OffsetDateTime>,
    at: OffsetDateTime,
) -> Duration {
    let actual = (starts_at - at).abs();
    scheduled_at.map_or(actual, |scheduled| actual.min((scheduled - at).abs()))
}

pub(super) async fn load_member_streams(
    conn: &impl Querier,
    channel_id: &str,
    window: (OffsetDateTime, OffsetDateTime),
) -> Result<Vec<RawStream>, PgError> {
    let rows = conn
        .query(&MEMBER_STREAMS, &[&channel_id, &window.0, &window.1])
        .await?;
    rows.iter().map(parse_stream).collect()
}

pub(super) async fn load_guest_streams(
    conn: &impl Querier,
    window: (OffsetDateTime, OffsetDateTime),
) -> Result<Vec<RawStream>, PgError> {
    let rows = conn.query(&GUEST_STREAMS, &[&window.0, &window.1]).await?;
    rows.iter().map(parse_stream).collect()
}

fn parse_stream(row: &PgRow) -> Result<RawStream, PgError> {
    let status_text: String = row.try_get(4).map_err(PgError::Db)?;
    Ok(RawStream {
        video_id: row.try_get(0).map_err(PgError::Db)?,
        host_channel_id: row.try_get(1).map_err(PgError::Db)?,
        provider: row.try_get(2).map_err(PgError::Db)?,
        from_session: row.try_get(3).map_err(PgError::Db)?,
        status: StreamStatus::parse(&status_text),
        title: row.try_get(5).map_err(PgError::Db)?,
        starts_at: row.try_get(6).map_err(PgError::Db)?,
        started_at: row.try_get(7).map_err(PgError::Db)?,
        ended_at: row.try_get(8).map_err(PgError::Db)?,
        topic_id: row.try_get(9).map_err(PgError::Db)?,
        is_premiere: row.try_get(10).map_err(PgError::Db)?,
        availability: row.try_get(11).map_err(PgError::Db)?,
        is_short: row.try_get(12).map_err(PgError::Db)?,
        broadcast_type: row.try_get(13).map_err(PgError::Db)?,
        collabo_talent_names: row.try_get(14).map_err(PgError::Db)?,
        observed_at: row.try_get(15).map_err(PgError::Db)?,
        end_reason: row.try_get(16).map_err(PgError::Db)?,
        scheduled_at: row.try_get(17).map_err(PgError::Db)?,
    })
}
