use std::collections::HashMap;

use aws_lc_rs::digest::{SHA256, digest};
use hololive_shared::postgres::{Json, Querier, Row as PgRow, TxOptions};
use serde::Serialize;
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

use super::pg::Columns;
use super::review::delete_rows;
use super::rows::{card_row, iso_date, list, validate_rows};
use super::sql::{
    COLLECTED_GUEST_STREAMS, COLLECTED_MEMBER_STREAMS, COLLECTED_POSTER_ROWS, COLLECTED_WEEK_STATE,
    EXPIRE_COLLECTED_POSTER, HAS_OFFICIAL_WEEK_POSTER, INSERT_COLLECTED_ROWS, LOCK_CHANNEL_NAME,
    LOCK_COLLECTED_POSTER, RECORD_COLLECTED_ROWS_FAILURE, UPSERT_COLLECTED_POSTER,
};
use super::types::{ChangeTarget, ReviewStatus, Row, RowsStatus, Term, Week};
use super::{Error, Store, begin, db, finish, read_only};

pub const COLLECTED_POST_URL: &str = "수집 일정";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamStatus {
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
pub struct CollectedRawStream {
    pub video_id: String,
    pub host_channel_id: String,
    pub provider: String,
    pub from_session: bool,
    pub status: StreamStatus,
    pub title: String,
    pub starts_at: OffsetDateTime,
    pub started_at: Option<OffsetDateTime>,
    pub ended_at: Option<OffsetDateTime>,
    pub topic_id: String,
    pub is_premiere: Option<bool>,
    pub availability: Option<String>,
    pub is_short: bool,
    pub broadcast_type: Option<String>,
    pub collabo_talent_names: Vec<String>,
    pub observed_at: Option<OffsetDateTime>,
    pub end_reason: Option<String>,
    pub scheduled_at: Option<OffsetDateTime>,
}

impl CollectedRawStream {
    pub fn start_gap(&self, at: OffsetDateTime) -> Duration {
        start_gap_between(self.starts_at, self.scheduled_at, at)
    }
}

pub fn start_gap_between(
    starts_at: OffsetDateTime,
    scheduled_at: Option<OffsetDateTime>,
    at: OffsetDateTime,
) -> Duration {
    let actual = (starts_at - at).abs();
    scheduled_at.map_or(actual, |scheduled| actual.min((scheduled - at).abs()))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollectedStreamsBatch {
    pub guest_streams: Vec<CollectedRawStream>,
    pub member_streams: HashMap<String, Vec<CollectedRawStream>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CollectedExpected {
    pub review_status: ReviewStatus,
    pub rows_status: RowsStatus,
    pub revision: i64,
    pub rows_revision: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectedPosterSnapshot {
    pub review_status: ReviewStatus,
    pub rows_status: RowsStatus,
    pub revision: i64,
    pub rows_revision: i64,
    pub rows_extracted_at: Option<OffsetDateTime>,
    pub rows: Vec<Row>,
}

impl CollectedPosterSnapshot {
    pub const fn expected(&self) -> CollectedExpected {
        CollectedExpected {
            review_status: self.review_status,
            rows_status: self.rows_status,
            revision: self.revision,
            rows_revision: self.rows_revision,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectedWeekState {
    pub poster_id: i64,
    pub official_exists: bool,
    pub poster: Option<CollectedPosterSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectedSaveRequest<'a> {
    pub poster_id: i64,
    pub channel_id: &'a str,
    pub week: Week,
    pub expected: Option<CollectedExpected>,
    pub rows: &'a [Row],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectedSaveOutcome {
    Saved,
    SupersededByOfficial,
    Stale,
}

pub fn collected_poster_id(channel_id: &str, week: Week) -> i64 {
    let key = format!(
        "collected:{channel_id}:{}:{}",
        iso_date(week.start()),
        iso_date(week.end())
    );
    let hash = digest(&SHA256, key.as_bytes());
    let head: [u8; 8] = hash.as_ref()[..8]
        .try_into()
        .expect("SHA-256 digest is 32 bytes");
    let top = u64::from_be_bytes(head) >> 4;
    i64::try_from(top).expect("60-bit digest fits in i64") + 1
}

#[derive(Serialize)]
struct CollectedRowRecord<'a> {
    ordinal: usize,
    start_time: &'a str,
    end_time: &'a str,
    tz: &'a str,
    source_zone: &'a str,
    status: &'static str,
    source_text: &'a str,
    badges: &'a [String],
    title_ko: &'a str,
    with_ko: &'a [String],
    place_ko: &'a str,
    tags_ko: &'a [String],
    note_ko: &'a str,
    terms: &'a [Term],
    doubt_ko: &'a str,
    warnings: &'a [String],
    day: String,
    edited_at: Option<String>,
}

fn encode_collected_rows(rows: &[Row]) -> Result<serde_json::Value, Error> {
    validate_rows(rows)?;
    let mut records = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let edited_at = row
            .edited_at
            .map(|at| at.format(&Rfc3339))
            .transpose()
            .map_err(|_| Error::Invalid("encode collected row edited_at".to_owned()))?;
        records.push(CollectedRowRecord {
            ordinal: index + 1,
            start_time: &row.start,
            end_time: &row.end,
            tz: &row.tz,
            source_zone: &row.source_zone,
            status: row.status.as_str(),
            source_text: &row.source_text,
            badges: &row.badges,
            title_ko: &row.title_ko,
            with_ko: &row.with_ko,
            place_ko: &row.place_ko,
            tags_ko: &row.tags_ko,
            note_ko: &row.note_ko,
            terms: &row.terms,
            doubt_ko: &row.doubt_ko,
            warnings: &row.warnings,
            day: iso_date(row.day),
            edited_at,
        });
    }
    serde_json::to_value(&records).map_err(|_| Error::Invalid("encode collected rows".to_owned()))
}

fn parse_label<T: std::str::FromStr>(action: &'static str, raw: String) -> Result<T, Error> {
    raw.parse().map_err(|_| Error::Corrupt {
        what: action,
        value: raw,
    })
}

fn collected_poster_row(row: &PgRow) -> Result<Row, Error> {
    let c = Columns::new(row, "load collected schedule poster rows");
    let mut item = card_row(&c, 0)?;
    let Json(terms): Json<Vec<Term>> = c.get(14)?;
    item.terms = terms;
    item.doubt_ko = c.get(15)?;
    item.warnings = list(&c, 16)?;
    item.edited_at = c.get(17)?;
    Ok(item)
}

fn parse_stream(row: &PgRow) -> Result<CollectedRawStream, Error> {
    let c = Columns::new(row, "load collected schedule streams");
    let status_text: String = c.get(4)?;
    Ok(CollectedRawStream {
        video_id: c.get(0)?,
        host_channel_id: c.get(1)?,
        provider: c.get(2)?,
        from_session: c.get(3)?,
        status: StreamStatus::parse(&status_text),
        title: c.get(5)?,
        starts_at: c.get(6)?,
        started_at: c.get(7)?,
        ended_at: c.get(8)?,
        topic_id: c.get(9)?,
        is_premiere: c.get(10)?,
        availability: c.get(11)?,
        is_short: c.get(12)?,
        broadcast_type: c.get(13)?,
        collabo_talent_names: list(&c, 14)?,
        observed_at: c.get(15)?,
        end_reason: c.get(16)?,
        scheduled_at: c.get(17)?,
    })
}

async fn load_poster_snapshot(
    tx: &impl Querier,
    poster_id: i64,
    c: &Columns<'_>,
    status_raw: String,
) -> Result<CollectedPosterSnapshot, Error> {
    const ACTION: &str = "load collected schedule week state";
    let review_status: ReviewStatus = parse_label(ACTION, status_raw)?;
    let rows_status_raw: String = c.get::<Option<String>>(2)?.ok_or_else(|| Error::Corrupt {
        what: ACTION,
        value: "missing rows_status".to_owned(),
    })?;
    let rows_status: RowsStatus = parse_label(ACTION, rows_status_raw)?;
    let revision = c.get::<Option<i64>>(3)?.ok_or_else(|| Error::Corrupt {
        what: ACTION,
        value: "missing revision".to_owned(),
    })?;
    let rows_revision = c.get::<Option<i64>>(4)?.ok_or_else(|| Error::Corrupt {
        what: ACTION,
        value: "missing rows_revision".to_owned(),
    })?;
    let rows_extracted_at: Option<OffsetDateTime> = c.get(5)?;
    let rows = if review_status == ReviewStatus::Confirmed {
        let stored = tx
            .query(&COLLECTED_POSTER_ROWS, &[&poster_id])
            .await
            .map_err(db("load collected schedule poster rows"))?;
        stored
            .iter()
            .map(collected_poster_row)
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    Ok(CollectedPosterSnapshot {
        review_status,
        rows_status,
        revision,
        rows_revision,
        rows_extracted_at,
        rows,
    })
}

async fn load_week_state(
    tx: &impl Querier,
    poster_id: i64,
    channel_id: &str,
    week: Week,
) -> Result<CollectedWeekState, Error> {
    const ACTION: &str = "load collected schedule week state";
    let (start, end) = (week.start(), week.end());
    let row = tx
        .query_one(
            &COLLECTED_WEEK_STATE,
            &[&poster_id, &channel_id, &start, &end],
        )
        .await
        .map_err(db(ACTION))?;
    let c = Columns::new(&row, ACTION);
    let official_exists: bool = c.get(0)?;
    let poster = match c.get::<Option<String>>(1)? {
        None => None,
        Some(status_raw) => Some(load_poster_snapshot(tx, poster_id, &c, status_raw).await?),
    };
    Ok(CollectedWeekState {
        poster_id,
        official_exists,
        poster,
    })
}

async fn load_streams_batch(
    tx: &impl Querier,
    channels: &[&str],
    window: (OffsetDateTime, OffsetDateTime),
) -> Result<CollectedStreamsBatch, Error> {
    const ACTION: &str = "load collected schedule streams";
    let guest_rows = tx
        .query(&COLLECTED_GUEST_STREAMS, &[&window.0, &window.1])
        .await
        .map_err(db(ACTION))?;
    let guest_streams = guest_rows
        .iter()
        .map(parse_stream)
        .collect::<Result<Vec<_>, _>>()?;
    let mut member_streams = HashMap::with_capacity(channels.len());
    for &channel_id in channels {
        let rows = tx
            .query(
                &COLLECTED_MEMBER_STREAMS,
                &[&channel_id, &window.0, &window.1],
            )
            .await
            .map_err(db(ACTION))?;
        let streams = rows
            .iter()
            .map(parse_stream)
            .collect::<Result<Vec<_>, _>>()?;
        member_streams.insert(channel_id.to_owned(), streams);
    }
    Ok(CollectedStreamsBatch {
        guest_streams,
        member_streams,
    })
}

async fn lock_collected(
    tx: &impl Querier,
    poster_id: i64,
) -> Result<Option<CollectedExpected>, Error> {
    const ACTION: &str = "lock collected schedule poster";
    let row = tx
        .query_opt(&LOCK_COLLECTED_POSTER, &[&poster_id])
        .await
        .map_err(db(ACTION))?;
    row.map(|row| {
        let c = Columns::new(&row, ACTION);
        Ok(CollectedExpected {
            review_status: c.parsed(0)?,
            rows_status: c.parsed(1)?,
            revision: c.get(2)?,
            rows_revision: c.get(3)?,
        })
    })
    .transpose()
}

async fn expire_poster_in_tx(tx: &impl Querier, poster_id: i64) -> Result<bool, Error> {
    const ACTION: &str = "expire collected schedule poster";
    let row = tx
        .query_one(&EXPIRE_COLLECTED_POSTER, &[&poster_id])
        .await
        .map_err(db(ACTION))?;
    let count: i64 = Columns::new(&row, ACTION).get(0)?;
    Ok(count > 0)
}

async fn save_collected_in_tx(
    tx: &impl Querier,
    request: &CollectedSaveRequest<'_>,
    payload: &serde_json::Value,
) -> Result<(CollectedSaveOutcome, bool), Error> {
    tx.execute(&LOCK_CHANNEL_NAME, &[&request.channel_id])
        .await
        .map_err(db("lock schedule poster channel"))?;
    let (start, end) = (request.week.start(), request.week.end());
    let official_row = tx
        .query_one(
            &HAS_OFFICIAL_WEEK_POSTER,
            &[&request.channel_id, &start, &end],
        )
        .await
        .map_err(db("check official schedule poster"))?;
    if Columns::new(&official_row, "check official schedule poster").get::<bool>(0)? {
        let expired = expire_poster_in_tx(tx, request.poster_id).await?;
        return Ok((CollectedSaveOutcome::SupersededByOfficial, expired));
    }
    let locked = lock_collected(tx, request.poster_id).await?;
    if locked != request.expected
        || locked.is_some_and(|current| current.review_status == ReviewStatus::Rejected)
    {
        return Ok((CollectedSaveOutcome::Stale, false));
    }
    let upserted = tx
        .query_opt(
            &UPSERT_COLLECTED_POSTER,
            &[
                &request.poster_id,
                &request.channel_id,
                &COLLECTED_POST_URL,
                &start,
                &end,
            ],
        )
        .await
        .map_err(db("upsert collected schedule poster"))?;
    if upserted.is_none() {
        return Ok((CollectedSaveOutcome::Stale, false));
    }
    delete_rows(tx, request.poster_id).await?;
    tx.execute(
        &INSERT_COLLECTED_ROWS,
        &[&request.poster_id, &Json(payload)],
    )
    .await
    .map_err(db("insert collected schedule poster rows"))?;
    Ok((CollectedSaveOutcome::Saved, true))
}

impl Store {
    pub(crate) async fn collected_week_state(
        &self,
        channel_id: &str,
        week: Week,
    ) -> Result<CollectedWeekState, Error> {
        let poster_id = collected_poster_id(channel_id, week);
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, read_only()).await?;
        let result = load_week_state(&tx, poster_id, channel_id, week).await;
        finish(tx, result).await
    }

    pub(crate) async fn collected_streams_for_channels(
        &self,
        channels: &[&str],
        window: (OffsetDateTime, OffsetDateTime),
    ) -> Result<CollectedStreamsBatch, Error> {
        if channels.is_empty() {
            return Ok(CollectedStreamsBatch::default());
        }
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, read_only()).await?;
        let result = load_streams_batch(&tx, channels, window).await;
        finish(tx, result).await
    }

    pub(crate) async fn save_collected_poster(
        &self,
        request: &CollectedSaveRequest<'_>,
    ) -> Result<CollectedSaveOutcome, Error> {
        let payload = encode_collected_rows(request.rows)?;
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, TxOptions::default()).await?;
        let result = save_collected_in_tx(&tx, request, &payload).await;
        let (outcome, notify) = finish(tx, result).await?;
        if notify {
            self.notify(ChangeTarget::channel(request.channel_id.to_owned()));
        }
        Ok(outcome)
    }

    pub(crate) async fn expire_collected_poster(
        &self,
        poster_id: i64,
        channel_id: &str,
    ) -> Result<bool, Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, TxOptions::default()).await?;
        let result = async {
            tx.execute(&LOCK_CHANNEL_NAME, &[&channel_id])
                .await
                .map_err(db("lock schedule poster channel"))?;
            expire_poster_in_tx(&tx, poster_id).await
        }
        .await;
        let expired = finish(tx, result).await?;
        if expired {
            self.notify(ChangeTarget::channel(channel_id.to_owned()));
        }
        Ok(expired)
    }

    pub(crate) async fn record_collected_rows_failure(
        &self,
        poster_id: i64,
        rows_revision: i64,
        reason: &str,
    ) -> Result<bool, Error> {
        let affected = self
            .lease()
            .await?
            .execute(
                &RECORD_COLLECTED_ROWS_FAILURE,
                &[&poster_id, &rows_revision, &reason],
            )
            .await
            .map_err(db("record collected schedule poster rows failure"))?;
        Ok(affected == 1)
    }
}
