use hololive_db::postgres::Querier;
use time::OffsetDateTime;

use super::pg::Columns;
use super::sql::{CLAIM_COLLAB, SETTLE_COLLAB};
use super::{
    connection::Store,
    error::{Error, db},
};

pub struct CollabInput {
    pub video_id: String,
    hash: Vec<u8>,
    claimed_at: OffsetDateTime,
    pub host: String,
    pub official_title: String,
    pub title: String,
    pub description: String,
    pub official: Vec<String>,
    pub mentions: Vec<String>,
}

#[derive(Default)]
pub struct Attendance {
    pub participating: Vec<String>,
    pub absent: Vec<String>,
    pub uncertain: Vec<String>,
}

pub enum CollabOutcome {
    Decided(Attendance),
    Blocked,
    Failed,
}

impl Store {
    pub async fn claim_collab(&self, now: OffsetDateTime) -> Result<Option<CollabInput>, Error> {
        const ACTION: &str = "claim collaboration decision";
        let row = self
            .lease()
            .await?
            .query_opt(&CLAIM_COLLAB, &[&now, &crate::gemini::MODEL])
            .await
            .map_err(db(ACTION))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let c = Columns::new(&row, ACTION);
        Ok(Some(CollabInput {
            video_id: c.get(0)?,
            hash: c.get(1)?,
            claimed_at: c.get(2)?,
            host: c.get(3)?,
            official_title: c.get(4)?,
            title: c.get(5)?,
            description: c.get(6)?,
            official: c.get(7)?,
            mentions: c.get(8)?,
        }))
    }

    pub async fn settle_collab(
        &self,
        input: &CollabInput,
        outcome: CollabOutcome,
    ) -> Result<bool, Error> {
        let (status, cast) = match outcome {
            CollabOutcome::Decided(cast) => ("decided", cast),
            CollabOutcome::Blocked => ("blocked", Attendance::default()),
            CollabOutcome::Failed => ("failed", Attendance::default()),
        };
        let affected = self
            .lease()
            .await?
            .execute(
                &SETTLE_COLLAB,
                &[
                    &input.video_id,
                    &input.hash,
                    &input.claimed_at,
                    &status,
                    &cast.participating,
                    &cast.absent,
                    &cast.uncertain,
                ],
            )
            .await
            .map_err(db("record collaboration decision"))?;
        Ok(affected == 1)
    }
}
