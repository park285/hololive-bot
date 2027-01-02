use std::collections::HashMap;

use hololive_db::postgres::{Json, Querier};
use serde::Serialize;
use time::OffsetDateTime;

use super::apply::{
    MAX_CHANGE_ITEMS, MAX_CHANGE_TEXT_CHARS, MAX_POST_CHARS, MAX_ROW_LIST_ITEMS,
    MAX_ROW_TEXT_CHARS, storable,
};
use super::pg::Columns;
use super::sql::{
    CORRECT_STREAM_POSTS, OFFICIAL_GUEST_VIDEOS, OFFICIAL_STREAMS, STREAM_POSTS,
    SYNC_STREAM_ANCHORS, TARGET_UPCOMING_STREAMS,
};
use super::types::{ChangeTarget, OfficialStream, PostStatus, PublishedSchedule};
use super::{
    connection::Store,
    error::{Error, db},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamPost {
    pub id: i64,
    pub body: String,
    pub withdrawn: bool,
    pub status: PostStatus,
    pub posted_at: OffsetDateTime,
    pub matched_current: bool,
}

pub struct StreamCorrection {
    pub prior: StreamPost,
    pub replacement: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnchorSyncFields {
    pub item: i32,
    pub source_text: String,
    pub with_ko: Vec<String>,
    pub place_ko: String,
}

pub struct StreamAnchorSync {
    pub prior: StreamPost,
    pub body: String,
    pub fields: Option<AnchorSyncFields>,
}

#[derive(Serialize)]
struct AnchorSyncRow<'a> {
    id: i64,
    prior: &'a str,
    body: &'a str,
    item: Option<i32>,
    source_text: &'a str,
    with_ko: &'a [String],
    place_ko: &'a str,
}

fn validate_anchor_sync(sync: &StreamAnchorSync) -> Result<(), Error> {
    let body_chars = sync.body.chars().count();
    let body_ok = (1..=MAX_POST_CHARS).contains(&body_chars) && storable([sync.body.as_str()]);
    let fields_ok = sync.fields.as_ref().is_none_or(|fields| {
        (1..=MAX_CHANGE_ITEMS).contains(&fields.item)
            && fields.source_text.chars().count() <= MAX_CHANGE_TEXT_CHARS
            && fields.place_ko.chars().count() <= MAX_ROW_TEXT_CHARS
            && fields.with_ko.len() <= MAX_ROW_LIST_ITEMS
            && fields
                .with_ko
                .iter()
                .all(|name| !name.trim().is_empty() && name.chars().count() <= MAX_ROW_TEXT_CHARS)
            && storable(
                [fields.source_text.as_str(), fields.place_ko.as_str()]
                    .into_iter()
                    .chain(fields.with_ko.iter().map(String::as_str)),
            )
    });
    if !body_ok || !fields_ok {
        return Err(Error::Invalid("invalid stream anchor sync".to_owned()));
    }
    Ok(())
}

impl Store {
    pub async fn stream_posts(
        &self,
        schedule: &PublishedSchedule,
        marker: &str,
    ) -> Result<Vec<StreamPost>, Error> {
        const ACTION: &str = "load derived stream posts";
        self.lease()
            .await?
            .query(
                &STREAM_POSTS,
                &[&schedule.poster_id, &schedule.extracted_at, &marker],
            )
            .await
            .map_err(db(ACTION))?
            .iter()
            .map(|row| {
                let c = Columns::new(row, ACTION);
                Ok(StreamPost {
                    id: c.get(0)?,
                    body: c.get(1)?,
                    withdrawn: c.get(2)?,
                    status: c.parsed(3)?,
                    posted_at: c.get(4)?,
                    matched_current: c.get(5)?,
                })
            })
            .collect()
    }

    pub async fn correct_stream_posts(
        &self,
        schedule: &PublishedSchedule,
        corrections: &[StreamCorrection],
    ) -> Result<(), Error> {
        const ACTION: &str = "correct derived stream posts";
        if corrections.is_empty() {
            return Ok(());
        }
        for correction in corrections {
            if let Some(body) = correction.replacement.as_deref() {
                let chars = body.chars().count();
                if !(1..=MAX_POST_CHARS).contains(&chars) || !storable([body]) {
                    return Err(Error::Invalid("invalid stream correction".to_owned()));
                }
            }
        }
        let ids: Vec<i64> = corrections.iter().map(|c| c.prior.id).collect();
        let prior: Vec<&str> = corrections.iter().map(|c| c.prior.body.as_str()).collect();
        let bodies: Vec<Option<&str>> = corrections
            .iter()
            .map(|c| c.replacement.as_deref())
            .collect();
        let row = self
            .lease()
            .await?
            .query_opt(
                &CORRECT_STREAM_POSTS,
                &[
                    &schedule.poster_id,
                    &schedule.extracted_at,
                    &ids,
                    &prior,
                    &bodies,
                ],
            )
            .await
            .map_err(db(ACTION))?;
        if let Some(row) = row {
            self.notify(ChangeTarget::channel(Columns::new(&row, ACTION).get(0)?));
        }
        Ok(())
    }

    pub async fn sync_stream_anchors(
        &self,
        schedule: &PublishedSchedule,
        syncs: &[StreamAnchorSync],
    ) -> Result<(), Error> {
        const ACTION: &str = "sync derived stream anchors";
        if syncs.is_empty() {
            return Ok(());
        }
        for sync in syncs {
            validate_anchor_sync(sync)?;
        }
        let rows: Vec<AnchorSyncRow<'_>> = syncs
            .iter()
            .map(|sync| match &sync.fields {
                Some(fields) => AnchorSyncRow {
                    id: sync.prior.id,
                    prior: &sync.prior.body,
                    body: &sync.body,
                    item: Some(fields.item),
                    source_text: &fields.source_text,
                    with_ko: &fields.with_ko,
                    place_ko: &fields.place_ko,
                },
                None => AnchorSyncRow {
                    id: sync.prior.id,
                    prior: &sync.prior.body,
                    body: &sync.body,
                    item: None,
                    source_text: "",
                    with_ko: &[],
                    place_ko: "",
                },
            })
            .collect();
        let payload = serde_json::to_value(&rows)
            .map_err(|error| Error::Invalid(format!("encode stream anchor sync: {error}")))?;
        let row = self
            .lease()
            .await?
            .query_opt(
                &SYNC_STREAM_ANCHORS,
                &[&schedule.poster_id, &schedule.extracted_at, &Json(payload)],
            )
            .await
            .map_err(db(ACTION))?;
        if let Some(row) = row {
            self.notify(ChangeTarget::channel(Columns::new(&row, ACTION).get(0)?));
        }
        Ok(())
    }

    pub async fn official_guest_videos(
        &self,
        after: OffsetDateTime,
        before: OffsetDateTime,
    ) -> Result<Vec<String>, Error> {
        const ACTION: &str = "list official collab videos";
        let rows = self
            .lease()
            .await?
            .query(&OFFICIAL_GUEST_VIDEOS, &[&after, &before])
            .await
            .map_err(db(ACTION))?;
        rows.iter()
            .map(|row| Columns::new(row, ACTION).get(0))
            .collect()
    }

    pub async fn official_streams(
        &self,
        video_ids: &[String],
    ) -> Result<HashMap<String, OfficialStream>, Error> {
        const ACTION: &str = "load official streams";
        if video_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = self
            .lease()
            .await?
            .query(&OFFICIAL_STREAMS, &[&video_ids])
            .await
            .map_err(db(ACTION))?;
        rows.iter()
            .map(|row| {
                let c = Columns::new(row, ACTION);
                let stream = OfficialStream {
                    video_id: c.get(0)?,
                    title: c.get(1)?,
                    starts_at: c.get(2)?,
                    guests: c.get(3)?,
                    channel_id: c.get(4)?,
                    topic_id: c.get(5)?,
                };
                Ok((stream.video_id.clone(), stream))
            })
            .collect()
    }

    pub async fn target_upcoming_streams(
        &self,
        channel_id: &str,
        after: OffsetDateTime,
        before: OffsetDateTime,
    ) -> Result<Vec<OfficialStream>, Error> {
        const ACTION: &str = "load target upcoming streams";
        let rows = self
            .lease()
            .await?
            .query(&TARGET_UPCOMING_STREAMS, &[&channel_id, &after, &before])
            .await
            .map_err(db(ACTION))?;
        rows.iter()
            .map(|row| {
                let c = Columns::new(row, ACTION);
                Ok(OfficialStream {
                    video_id: c.get(0)?,
                    title: c.get(1)?,
                    starts_at: c.get(2)?,
                    guests: Vec::new(),
                    channel_id: channel_id.to_owned(),
                    topic_id: c.get(3)?,
                })
            })
            .collect()
    }
}
