use hololive_db::postgres::{Json, Querier};
use hololive_model::contracts::xtimeline::SCHEMA_VERSION;
pub use hololive_model::contracts::xtimeline::{Author, Post, Quote};
use time::OffsetDateTime;

use super::pg::Columns;
use super::sql::{WANT_X_TIMELINES, X_TIMELINE};
use super::{Error, Store, db};

#[cfg(any(test, feature = "test-support"))]
pub mod fixture;

const LOAD: &str = "load X timeline";

#[derive(Debug, PartialEq, Eq)]
pub struct XTimeline {
    pub collected_at: OffsetDateTime,
    pub covered_from: OffsetDateTime,
    pub posts: Vec<Post>,
}

impl Store {
    pub async fn want_x_timelines(
        &self,
        x_user_ids: &[String],
        wanted_from: OffsetDateTime,
        wanted_until: OffsetDateTime,
    ) -> Result<u64, Error> {
        self.lease()
            .await?
            .execute(
                &WANT_X_TIMELINES,
                &[&x_user_ids, &wanted_from, &wanted_until],
            )
            .await
            .map_err(db("register X timeline demand"))
    }

    pub async fn x_timeline(
        &self,
        x_user_id: &str,
        since: OffsetDateTime,
    ) -> Result<Option<XTimeline>, Error> {
        let row = self
            .lease()
            .await?
            .query_opt(&X_TIMELINE, &[&x_user_id, &since])
            .await
            .map_err(db(LOAD))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let columns = Columns::new(&row, LOAD);
        if let Some(version) = columns.get::<Option<i16>>(2)?
            && version != SCHEMA_VERSION
        {
            return Err(Error::Corrupt {
                what: "X timeline post schema version",
                value: version.to_string(),
            });
        }
        let Json(posts) = columns.get::<Json<Vec<Post>>>(3)?;
        Ok(Some(XTimeline {
            collected_at: columns.get(0)?,
            covered_from: columns.get(1)?,
            posts,
        }))
    }
}
