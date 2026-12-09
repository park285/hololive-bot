use std::collections::HashMap;

use hololive_shared::postgres::Querier;
use time::OffsetDateTime;

use super::pg::Columns;
use super::sql::{OFFICIAL_GUEST_VIDEOS, OFFICIAL_STREAMS};
use super::types::OfficialStream;
use super::{Error, Store, db};

impl Store {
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
