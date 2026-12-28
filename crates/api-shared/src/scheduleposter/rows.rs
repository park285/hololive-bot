use std::collections::HashMap;

use hololive_db::postgres::{Json, Querier, Row as PgRow, Statement, ToSql, TxOptions};
use serde::Serialize;
use time::format_description::well_known::Rfc3339;
use time::{Date, Duration, OffsetDateTime};

use super::apply::{
    MAX_ROW_LIST_ITEMS, MAX_ROW_TEXT_CHARS, MAX_ROW_TZ_CHARS, storable, valid_clock,
};
use super::notices::insert_notice;
use super::pg::Columns;
use super::posts::{published_changes, published_changes_batch};
use super::review::delete_rows;
use super::sql::{
    EXPIRE_COLLECTED_FOR_WEEK, INSERT_ROWS, LOCK_CHANNEL_NAME, NOTICE_ROWS,
    OTHER_PUBLISHED_SCHEDULES, PENDING_ROWS, POSTER_ROWS, POSTER_SCHEDULE, PUBLISHED_POSTER,
    PUBLISHED_ROWS, PUBLISHED_SCHEDULES, RECORD_ROWS, RECORD_ROWS_FAILURE, WEEK_TERMS,
    WEEKLY_SOURCES,
};
use super::types::{
    CardRequest, Change, ChangeTarget, NoticeKind, PendingRows, PosterSchedule, PublishedSchedule,
    Row, RowStatus, Slot, Term, Week,
};
use super::{Error, Store, apply_changes, begin, db, finish, list_limit, read_only};

pub const MAX_ROWS: usize = 100;
const MAX_ROWS_DAY_SHIFT: i32 = 1;

pub fn validate_rows(rows: &[Row]) -> Result<(), Error> {
    if rows.is_empty() || rows.len() > MAX_ROWS {
        return Err(Error::Invalid(format!(
            "validate schedule poster rows: rows must be 1..{MAX_ROWS}, got {}",
            rows.len()
        )));
    }
    for (index, row) in rows.iter().enumerate() {
        row.validate().map_err(|detail| {
            Error::Invalid(format!(
                "validate schedule poster rows: row {}: {detail}",
                index + 1
            ))
        })?;
    }
    Ok(())
}

pub(super) fn iso_date(day: Date) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        day.year(),
        u8::from(day.month()),
        day.day()
    )
}

impl Row {
    fn validate(&self) -> Result<(), String> {
        if !(1..=9999).contains(&self.day.year()) {
            return Err(format!(
                "day \"{}\" must be a date in years 1..9999",
                iso_date(self.day)
            ));
        }
        for clock in [&self.start, &self.end] {
            if !clock.is_empty() && !valid_clock(clock) {
                return Err(format!("time \"{clock}\" is not H:MM or HH:MM up to 29:59"));
            }
        }
        self.validate_lengths()?;
        if !self.storable() {
            return Err("text must be valid UTF-8 without NUL".to_owned());
        }
        Ok(())
    }

    fn validate_lengths(&self) -> Result<(), String> {
        for (name, value, min, max) in [
            ("source_text", &self.source_text, 1, MAX_ROW_TEXT_CHARS),
            ("title_ko", &self.title_ko, 1, MAX_ROW_TEXT_CHARS),
            ("place_ko", &self.place_ko, 0, MAX_ROW_TEXT_CHARS),
            ("note_ko", &self.note_ko, 0, MAX_ROW_TEXT_CHARS),
            ("doubt_ko", &self.doubt_ko, 0, MAX_ROW_TEXT_CHARS),
            ("tz", &self.tz, 0, MAX_ROW_TZ_CHARS),
            ("source_zone", &self.source_zone, 0, MAX_ROW_TZ_CHARS),
        ] {
            let count = value.chars().count();
            if !(min..=max).contains(&count) {
                return Err(format!(
                    "{name} must be {min}..{max} characters, got {count}"
                ));
            }
        }
        for list in [&self.badges, &self.with_ko, &self.tags_ko, &self.warnings] {
            if list.len() > MAX_ROW_LIST_ITEMS {
                return Err(format!(
                    "list must have at most {MAX_ROW_LIST_ITEMS} items, got {}",
                    list.len()
                ));
            }
        }
        Ok(())
    }

    fn storable(&self) -> bool {
        let lists = [&self.badges, &self.with_ko, &self.tags_ko, &self.warnings];
        storable(
            [
                self.start.as_str(),
                &self.end,
                &self.tz,
                &self.source_zone,
                &self.source_text,
                &self.title_ko,
                &self.place_ko,
                &self.note_ko,
                &self.doubt_ko,
            ]
            .into_iter()
            .chain(lists.into_iter().flatten().map(String::as_str))
            .chain(
                self.terms
                    .iter()
                    .flat_map(|term| [term.source.as_str(), &term.ko, &term.basis]),
            ),
        )
    }
}

#[derive(Serialize)]
struct RowRecord<'a> {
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

pub(super) fn encode_rows(rows: &[Row]) -> Result<serde_json::Value, Error> {
    validate_rows(rows)?;
    let mut records = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let edited_at = row
            .edited_at
            .map(|at| at.format(&Rfc3339))
            .transpose()
            .map_err(|_| Error::Invalid("encode row edited_at".to_owned()))?;
        records.push(RowRecord {
            ordinal: index + 1,
            start_time: &row.start,
            end_time: &row.end,
            tz: &row.tz,
            source_zone: &row.source_zone,
            status: row.status.into_str(),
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
    serde_json::to_value(&records).map_err(|_| Error::Invalid("encode rows".to_owned()))
}

impl PublishedSchedule {
    pub fn slots(&self) -> Vec<Slot> {
        apply_changes(&self.rows, &self.changes)
    }

    pub fn updated_at(&self) -> OffsetDateTime {
        latest_edit(self.extracted_at, &self.rows, &self.changes)
    }

    pub fn updated_at_with(&self, changes: &[Change]) -> OffsetDateTime {
        latest_edit(self.extracted_at, &self.rows, changes)
    }
}

impl PosterSchedule {
    pub fn slots(&self) -> Vec<Slot> {
        apply_changes(&self.rows, &self.changes)
    }

    pub fn updated_at(&self) -> Option<OffsetDateTime> {
        self.extracted_at
            .map(|extracted_at| latest_edit(extracted_at, &self.rows, &self.changes))
    }
}

fn latest_edit(extracted_at: OffsetDateTime, rows: &[Row], changes: &[Change]) -> OffsetDateTime {
    let edits = rows.iter().filter_map(|row| row.edited_at);
    let changes = changes
        .iter()
        .filter(|change| change.kind.applied())
        .flat_map(|change| [change.recorded_at, change.edited_at])
        .flatten();
    edits.chain(changes).fold(extracted_at, OffsetDateTime::max)
}

pub(super) fn list(columns: &Columns<'_>, index: usize) -> Result<Vec<String>, Error> {
    Ok(columns
        .get::<Option<Vec<String>>>(index)?
        .unwrap_or_default())
}

fn status(columns: &Columns<'_>, index: usize) -> Result<RowStatus, Error> {
    columns.parsed(index)
}

pub(super) fn week(start: Option<Date>, end: Option<Date>) -> Result<Option<Week>, Error> {
    match (start, end) {
        (Some(start), Some(end)) => Week::new(start, end).map(Some),
        _ => Ok(None),
    }
}

pub(super) fn card_row(c: &Columns<'_>, offset: usize) -> Result<Row, Error> {
    let mut row = Row::new(
        c.get(offset + 1)?,
        status(c, offset + 6)?,
        c.get::<String>(offset + 7)?,
    );
    row.ordinal = c.small(offset)?;
    row.start = c.get(offset + 2)?;
    row.end = c.get(offset + 3)?;
    row.tz = c.get(offset + 4)?;
    row.source_zone = c.get(offset + 5)?;
    row.badges = list(c, offset + 8)?;
    row.title_ko = c.get(offset + 9)?;
    row.with_ko = list(c, offset + 10)?;
    row.place_ko = c.get(offset + 11)?;
    row.tags_ko = list(c, offset + 12)?;
    row.note_ko = c.get(offset + 13)?;
    Ok(row)
}

fn poster_row(row: &PgRow) -> Result<Row, Error> {
    let c = Columns::new(row, "load rows");
    let mut item = card_row(&c, 0)?;
    item.doubt_ko = c.get(14)?;
    item.warnings = list(&c, 15)?;
    item.edited_at = c.get(16)?;
    Ok(item)
}

fn schedule_header(row: &PgRow) -> Result<PublishedSchedule, Error> {
    let c = Columns::new(row, "load rows");
    Ok(PublishedSchedule {
        poster_id: c.get(0)?,
        week: Week::new(c.get(1)?, c.get(2)?)?,
        extracted_at: c.get(3)?,
        posted_at: c.get(4)?,
        rows_pending: c.get(5)?,
        rows_day_shift: c.small(6)?,
        provisional: c.get(7)?,
        rows: Vec::new(),
        changes: Vec::new(),
    })
}

fn card_item(row: &PgRow) -> Result<Row, Error> {
    let c = Columns::new(row, "load rows");
    let mut item = card_row(&c, 8)?;
    item.edited_at = c.get(22)?;
    item.doubt_ko = c.get(23)?;
    Ok(item)
}

pub(super) async fn card_rows(
    tx: &impl Querier,
    statement: &Statement,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Option<PublishedSchedule>, Error> {
    let rows = tx.query(statement, params).await.map_err(db("load rows"))?;
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    let mut schedule = schedule_header(first)?;
    schedule.rows = rows.iter().map(card_item).collect::<Result<_, _>>()?;
    schedule.changes = published_changes(tx, schedule.poster_id, schedule.extracted_at).await?;
    Ok(Some(schedule))
}

async fn schedules(
    tx: &impl Querier,
    channels: &[&str],
    on: Date,
) -> Result<Vec<Option<PublishedSchedule>>, Error> {
    let rows = tx
        .query(&PUBLISHED_SCHEDULES, &[&channels, &on])
        .await
        .map_err(db("load published schedules"))?;
    let mut schedules: Vec<Option<PublishedSchedule>> = vec![None; channels.len()];
    for row in &rows {
        let position =
            Columns::new(row, "load published schedules").position(24, channels.len())?;
        let slot = &mut schedules[position];
        let schedule = match slot {
            Some(schedule) => schedule,
            None => slot.insert(schedule_header(row)?),
        };
        schedule.rows.push(card_item(row)?);
    }
    let versions: Vec<_> = schedules
        .iter()
        .flatten()
        .map(|schedule| (schedule.poster_id, schedule.extracted_at))
        .collect();
    let changes = published_changes_batch(tx, &versions).await?;
    for (schedule, changes) in schedules.iter_mut().flatten().zip(changes) {
        schedule.changes = changes;
    }
    Ok(schedules)
}

async fn other_schedules(
    tx: &impl Querier,
    exclude_channel: &str,
    week: Week,
) -> Result<Vec<(String, PublishedSchedule)>, Error> {
    const ACTION: &str = "load other published schedules";
    let (start, end) = (week.start(), week.end());
    let rows = tx
        .query(
            &OTHER_PUBLISHED_SCHEDULES,
            &[&exclude_channel, &start, &end],
        )
        .await
        .map_err(db(ACTION))?;
    let mut schedules: Vec<(String, PublishedSchedule)> = Vec::new();
    for row in &rows {
        let c = Columns::new(row, ACTION);
        let poster_id: i64 = c.get(0)?;
        let channel: String = c.get(24)?;
        let item = card_item(row)?;
        if let Some((_, schedule)) = schedules.last_mut()
            && schedule.poster_id == poster_id
        {
            schedule.rows.push(item);
        } else {
            let mut schedule = schedule_header(row)?;
            schedule.rows.push(item);
            schedules.push((channel, schedule));
        }
    }
    let versions: Vec<_> = schedules
        .iter()
        .map(|(_, schedule)| (schedule.poster_id, schedule.extracted_at))
        .collect();
    let changes = published_changes_batch(tx, &versions).await?;
    for ((_, schedule), changes) in schedules.iter_mut().zip(changes) {
        schedule.changes = changes;
    }
    Ok(schedules)
}

async fn record_rows(
    tx: &impl Querier,
    item: &PendingRows,
    payload: &serde_json::Value,
    day_shift: i16,
) -> Result<bool, Error> {
    const ACTION: &str = "mark rows extracted";
    tx.execute(&LOCK_CHANNEL_NAME, &[&item.channel_id])
        .await
        .map_err(db("lock schedule poster channel"))?;
    let marked = tx
        .query_opt(&RECORD_ROWS, &[&item.id, &item.rows_revision, &day_shift])
        .await
        .map_err(db(ACTION))?;
    let Some(marked) = marked else {
        return Ok(false);
    };
    let first_rows: bool = Columns::new(&marked, ACTION).get(0)?;
    delete_rows(tx, item.id).await?;
    tx.execute(&INSERT_ROWS, &[&item.id, &Json(payload)])
        .await
        .map_err(db("insert rows"))?;
    let shift = Duration::days(i64::from(day_shift));
    let (start, end) = (item.week.start() + shift, item.week.end() + shift);
    tx.execute(
        &EXPIRE_COLLECTED_FOR_WEEK,
        &[&item.channel_id, &start, &end],
    )
    .await
    .map_err(db("expire collected schedule poster"))?;
    if first_rows {
        insert_notice(tx, NoticeKind::Published, item.id, None).await?;
    }
    Ok(true)
}

impl Store {
    pub async fn pending_rows(&self, today: Date, limit: i64) -> Result<Vec<PendingRows>, Error> {
        const ACTION: &str = "list pending schedule poster rows";
        let lease = self.lease().await?;
        let rows = lease
            .query(&PENDING_ROWS, &[&today, &list_limit(limit)])
            .await
            .map_err(db(ACTION))?;
        rows.iter()
            .map(|row| {
                let c = Columns::new(row, ACTION);
                Ok(PendingRows {
                    id: c.get(0)?,
                    channel_id: c.get(1)?,
                    image_url: c.get(2)?,
                    image_sha256: c.get(3)?,
                    week: Week::new(c.get(4)?, c.get(5)?)?,
                    rows_revision: c.get(6)?,
                })
            })
            .collect()
    }

    pub async fn week_terms(&self, item: &PendingRows) -> Result<Vec<Term>, Error> {
        self.week_terms_for(item.id, item.week).await
    }

    pub async fn week_terms_for(&self, poster_id: i64, week: Week) -> Result<Vec<Term>, Error> {
        const ACTION: &str = "list schedule poster week terms";
        let (start, end) = (week.start(), week.end());
        let rows = self
            .lease()
            .await?
            .query(&WEEK_TERMS, &[&poster_id, &start, &end])
            .await
            .map_err(db(ACTION))?;
        rows.iter()
            .map(|row| {
                let c = Columns::new(row, ACTION);
                Ok(Term {
                    source: c.get::<Option<String>>(0)?.unwrap_or_default(),
                    ko: c.get::<Option<String>>(1)?.unwrap_or_default(),
                    basis: String::new(),
                })
            })
            .collect()
    }

    pub async fn record_rows(
        &self,
        item: &PendingRows,
        rows: &[Row],
        day_shift: i32,
    ) -> Result<bool, Error> {
        if !(-MAX_ROWS_DAY_SHIFT..=MAX_ROWS_DAY_SHIFT).contains(&day_shift) {
            return Err(Error::Invalid(format!(
                "record schedule poster rows: day shift {day_shift} is outside -{MAX_ROWS_DAY_SHIFT}..{MAX_ROWS_DAY_SHIFT}"
            )));
        }
        let payload = encode_rows(rows)?;
        let shift = i16::try_from(day_shift).unwrap_or_default();
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, TxOptions::default()).await?;
        let result = record_rows(&tx, item, &payload, shift).await;
        let recorded = finish(tx, result).await?;
        if recorded {
            self.notify(ChangeTarget::channel(item.channel_id.clone()));
        }
        Ok(recorded)
    }

    pub async fn record_rows_failure(
        &self,
        item: &PendingRows,
        reason: &str,
    ) -> Result<bool, Error> {
        let affected = self
            .lease()
            .await?
            .execute(
                &RECORD_ROWS_FAILURE,
                &[&item.id, &item.rows_revision, &reason],
            )
            .await
            .map_err(db("record schedule poster rows failure"))?;
        Ok(affected == 1)
    }

    pub async fn published_rows(
        &self,
        channel_id: &str,
        on: Date,
    ) -> Result<Option<PublishedSchedule>, Error> {
        Ok(self
            .published_schedules(&[channel_id], on)
            .await?
            .pop()
            .flatten())
    }

    pub async fn published_schedules(
        &self,
        channels: &[&str],
        on: Date,
    ) -> Result<Vec<Option<PublishedSchedule>>, Error> {
        if channels.is_empty() {
            return Ok(Vec::new());
        }
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, read_only()).await?;
        let result = schedules(&tx, channels, on).await;
        finish(tx, result).await
    }

    pub async fn other_published_schedules(
        &self,
        exclude_channel: &str,
        week: Week,
    ) -> Result<Vec<(String, PublishedSchedule)>, Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, read_only()).await?;
        let result = other_schedules(&tx, exclude_channel, week).await;
        finish(tx, result).await
    }

    pub async fn weekly_sources(
        &self,
        ids: &[i64],
    ) -> Result<HashMap<i64, (Option<OffsetDateTime>, String)>, Error> {
        const ACTION: &str = "load weekly collab sources";
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = self
            .lease()
            .await?
            .query(&WEEKLY_SOURCES, &[&ids])
            .await
            .map_err(db(ACTION))?;
        rows.iter()
            .map(|row| {
                let c = Columns::new(row, ACTION);
                Ok((c.get(0)?, (c.get(1)?, c.get(2)?)))
            })
            .collect()
    }

    pub async fn published_member_rows(
        &self,
        request: &CardRequest,
    ) -> Result<Option<PublishedSchedule>, Error> {
        self.card_rows(&PUBLISHED_ROWS, &[&request.channel_id, &request.on])
            .await
    }

    pub async fn member_poster_rows(
        &self,
        poster_id: i64,
        request: &CardRequest,
    ) -> Result<Option<PublishedSchedule>, Error> {
        self.card_rows(
            &NOTICE_ROWS,
            &[&request.channel_id, &request.on, &poster_id],
        )
        .await
    }

    async fn card_rows(
        &self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Option<PublishedSchedule>, Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, read_only()).await?;
        let result = card_rows(&tx, statement, params).await;
        finish(tx, result).await
    }

    pub async fn poster_rows(&self, id: i64, on: Date) -> Result<PosterSchedule, Error> {
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, read_only()).await?;
        let result = poster_rows(&tx, id, on).await;
        finish(tx, result).await
    }
}

pub(super) fn poster_header(
    row: &PgRow,
    action: &'static str,
) -> Result<(PosterSchedule, String), Error> {
    let c = Columns::new(row, action);
    let schedule = PosterSchedule {
        poster_id: c.get(0)?,
        confirmed: c.get(2)?,
        week: None,
        extracted_at: None,
        posted_at: c.get(6)?,
        rows_pending: c.get(7)?,
        rows_day_shift: c.small(8)?,
        today_poster_id: None,
        rows: Vec::new(),
        changes: Vec::new(),
    };
    Ok((schedule, c.get(1)?))
}

type StoredWeek = (Option<Week>, Option<OffsetDateTime>);

pub(super) fn poster_week(row: &PgRow, action: &'static str) -> Result<StoredWeek, Error> {
    let c = Columns::new(row, action);
    Ok((week(c.get(3)?, c.get(4)?)?, c.get(5)?))
}

async fn poster_rows(tx: &impl Querier, id: i64, on: Date) -> Result<PosterSchedule, Error> {
    const ACTION: &str = "load poster";
    let row = tx
        .query_opt(&POSTER_SCHEDULE, &[&id])
        .await
        .map_err(db(ACTION))?
        .ok_or(Error::NotFound)?;
    let (mut schedule, channel_id) = poster_header(&row, ACTION)?;
    if !schedule.confirmed {
        return Ok(schedule);
    }
    let (week, extracted_at) = poster_week(&row, ACTION)?;
    schedule.week = week;
    let today = tx
        .query_opt(&PUBLISHED_POSTER, &[&channel_id, &on])
        .await
        .map_err(db("load published poster"))?;
    schedule.today_poster_id = today
        .map(|row| Columns::new(&row, "load published poster").get(0))
        .transpose()?;
    let Some(extracted_at) = extracted_at else {
        return Ok(schedule);
    };
    schedule.extracted_at = Some(extracted_at);
    load_poster_rows(tx, &mut schedule, extracted_at).await?;
    Ok(schedule)
}

pub(super) async fn load_poster_rows(
    tx: &impl Querier,
    schedule: &mut PosterSchedule,
    extracted_at: OffsetDateTime,
) -> Result<(), Error> {
    let rows = tx
        .query(&POSTER_ROWS, &[&schedule.poster_id])
        .await
        .map_err(db("load rows"))?;
    schedule.rows = rows.iter().map(poster_row).collect::<Result<_, _>>()?;
    schedule.changes = published_changes(tx, schedule.poster_id, extracted_at).await?;
    Ok(())
}
