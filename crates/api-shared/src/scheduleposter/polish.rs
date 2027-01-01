use hololive_db::postgres::{Querier, ToSql, TxOptions};

use super::apply::{MAX_ROW_LIST_ITEMS, MAX_ROW_TEXT_CHARS};
use super::pg::Columns;
use super::rows::{load_poster_rows, poster_header, poster_week};
use super::sql::{LOCK_POSTER_SCHEDULE, MEMO, POLISH_CHANGE, POLISH_ROW, SAVE_MEMO};
use super::types::{ChangeTarget, Korean, Memo, PublishedSchedule, Slot, SlotEdit, SlotKey};
use super::{
    connection::{Store, begin, finish},
    error::{Error, db},
};

pub const MAX_MEMO_CHARS: usize = 4000;

pub fn valid_memo(body: &str) -> bool {
    body.chars().count() <= MAX_MEMO_CHARS && !body.chars().any(|c| c != '\n' && c.is_control())
}

impl SlotKey {
    const fn matches(self, slot: &Slot) -> bool {
        match self {
            Self::Added { post_id, item } => {
                slot.added_post_id == post_id && slot.added_item == item
            }
            Self::Row(ordinal) => slot.added_post_id == 0 && slot.row.ordinal == ordinal,
        }
    }
}

impl Korean {
    fn validate(&self) -> Result<(), Error> {
        if self.with_ko.len() > MAX_ROW_LIST_ITEMS || self.tags_ko.len() > MAX_ROW_LIST_ITEMS {
            return Err(Error::InvalidKorean("list must have at most 40 items"));
        }
        let mut required = std::iter::once(&self.title_ko)
            .chain(&self.with_ko)
            .chain(&self.tags_ko);
        if required.any(String::is_empty) {
            return Err(Error::InvalidKorean(
                "title and list items must not be empty",
            ));
        }
        let mut texts = [&self.title_ko, &self.place_ko, &self.note_ko]
            .into_iter()
            .chain(&self.with_ko)
            .chain(&self.tags_ko);
        if texts.any(|text| {
            text.chars().count() > MAX_ROW_TEXT_CHARS || text.chars().any(char::is_control)
        }) {
            return Err(Error::InvalidKorean(
                "text must be at most 1000 characters without control characters",
            ));
        }
        Ok(())
    }

    fn search_text(&self) -> String {
        std::iter::once(self.title_ko.as_str())
            .chain(self.with_ko.iter().map(String::as_str))
            .chain(std::iter::once(self.place_ko.as_str()))
            .chain(self.tags_ko.iter().map(String::as_str))
            .chain(std::iter::once(self.note_ko.as_str()))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

async fn polish(
    tx: &impl Querier,
    poster_id: i64,
    slot: &Slot,
    korean: &Korean,
) -> Result<(), Error> {
    let text = korean.search_text();
    let fields: [&(dyn ToSql + Sync); 6] = [
        &korean.title_ko,
        &korean.with_ko,
        &korean.place_ko,
        &korean.tags_ko,
        &korean.note_ko,
        &text,
    ];
    let affected = if let Some(change) = slot.korean_step() {
        let item = i16::try_from(change.item).unwrap_or_default();
        let mut params: Vec<&(dyn ToSql + Sync)> = vec![&change.post_id, &item];
        params.extend(fields);
        params.extend([&change.recorded_at as &(dyn ToSql + Sync), &poster_id]);
        tx.execute(&POLISH_CHANGE, &params).await
    } else {
        let ordinal = i16::try_from(slot.row.ordinal).unwrap_or_default();
        let mut params: Vec<&(dyn ToSql + Sync)> = vec![&poster_id, &ordinal];
        params.extend(fields);
        tx.execute(&POLISH_ROW, &params).await
    }
    .map_err(db("write korean fields"))?;
    if affected == 1 {
        Ok(())
    } else {
        Err(Error::RevisionConflict)
    }
}

async fn locked_schedule(
    tx: &impl Querier,
    poster_id: i64,
) -> Result<(PublishedSchedule, String), Error> {
    const ACTION: &str = "lock poster";
    let row = tx
        .query_opt(&LOCK_POSTER_SCHEDULE, &[&poster_id])
        .await
        .map_err(db(ACTION))?
        .ok_or(Error::NotFound)?;
    let (mut schedule, channel_id) = poster_header(&row, ACTION)?;
    let (week, extracted_at) = poster_week(&row, ACTION)?;
    let (Some(week), Some(extracted_at), true) = (week, extracted_at, schedule.confirmed) else {
        return Err(Error::InvalidState);
    };
    load_poster_rows(tx, &mut schedule, extracted_at).await?;
    let published = PublishedSchedule {
        poster_id,
        week,
        extracted_at,
        posted_at: schedule.posted_at,
        rows_pending: schedule.rows_pending,
        rows_day_shift: schedule.rows_day_shift,
        provisional: false,
        rows: schedule.rows,
        changes: schedule.changes,
    };
    Ok((published, channel_id))
}

async fn polish_slot(tx: &impl Querier, poster_id: i64, edit: &SlotEdit) -> Result<String, Error> {
    let (schedule, channel_id) = locked_schedule(tx, poster_id).await?;
    if schedule.updated_at().replace_nanosecond(0).ok() != Some(edit.seen) {
        return Err(Error::RevisionConflict);
    }
    let slots = schedule.slots();
    let slot = slots
        .iter()
        .find(|slot| edit.key.matches(slot))
        .ok_or(Error::RevisionConflict)?;
    polish(tx, poster_id, slot, &edit.korean).await?;
    Ok(channel_id)
}

impl Store {
    pub async fn polish_slot(&self, poster_id: i64, edit: &SlotEdit) -> Result<(), Error> {
        edit.korean.validate()?;
        let mut lease = self.lease().await?;
        let tx = begin(&mut lease, TxOptions::default()).await?;
        let result = polish_slot(&tx, poster_id, edit).await;
        let channel_id = finish(tx, result).await?;
        self.notify(ChangeTarget::channel(channel_id));
        Ok(())
    }

    pub async fn translation_memo(&self) -> Result<Memo, Error> {
        const ACTION: &str = "load schedule poster translation memo";
        let row = self
            .lease()
            .await?
            .query_one(&MEMO, &[])
            .await
            .map_err(db(ACTION))?;
        let c = Columns::new(&row, ACTION);
        Ok(Memo {
            body: c.get(0)?,
            revision: c.get(1)?,
            updated_at: c.get(2)?,
        })
    }

    pub async fn save_translation_memo(
        &self,
        expected_revision: i64,
        body: &str,
    ) -> Result<i64, Error> {
        const ACTION: &str = "save schedule poster translation memo";
        if !valid_memo(body) {
            return Err(Error::InvalidMemo);
        }
        let row = self
            .lease()
            .await?
            .query_opt(&SAVE_MEMO, &[&expected_revision, &body])
            .await
            .map_err(db(ACTION))?
            .ok_or(Error::RevisionConflict)?;
        Columns::new(&row, ACTION).get(0)
    }
}
