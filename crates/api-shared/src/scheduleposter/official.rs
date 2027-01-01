use std::collections::HashMap;

use hololive_db::postgres::Querier;
use time::OffsetDateTime;

use super::pg::Columns;
use super::sql::{CORRECT_STREAM_POSTS, OFFICIAL_GUEST_VIDEOS, OFFICIAL_STREAMS, STREAM_POSTS};
use super::types::{ChangeTarget, OfficialStream, PublishedSchedule};
use super::{
    connection::Store,
    error::{Error, db},
};

pub struct StreamPost {
    pub id: i64,
    pub body: String,
    pub withdrawn: bool,
}

pub struct StreamCorrection {
    pub prior: StreamPost,
    pub replacement: Option<String>,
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
                };
                Ok((stream.video_id.clone(), stream))
            })
            .collect()
    }
}
