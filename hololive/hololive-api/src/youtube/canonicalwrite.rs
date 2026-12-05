use std::time::SystemTime;

use hololive_shared::postgres::{self, FromSql, Querier, Row};
use hololive_shared::youtube::timestamp::canonical;

use crate::youtube::model::{CommunityPost, Notification, Tracking, Video, Watermark};

mod content;
mod derive;
mod error;
mod outbox;
mod rows;
mod sent_state;
#[cfg(test)]
mod tests;
mod tracking;
mod validate;

pub use error::{PayloadProblem, RecordProblem, Subject, WriteError};

const BATCH_MAX_SIZE: usize = 50;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VideoBatch {
    pub videos: Vec<Video>,
    pub notifications: Vec<Notification>,
    pub tracking: Vec<Tracking>,
    pub watermark: Option<Watermark>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommunityBatch {
    pub posts: Vec<CommunityPost>,
    pub notifications: Vec<Notification>,
    pub tracking: Vec<Tracking>,
    pub watermark: Option<Watermark>,
}

fn column<'a, T: FromSql<'a>>(
    row: &'a Row,
    index: usize,
    action: &'static str,
) -> Result<T, WriteError> {
    row.try_get(index)
        .map_err(|source| WriteError::query(action)(postgres::Error::Db(source)))
}

pub async fn persist_videos(querier: &impl Querier, batch: VideoBatch) -> Result<(), WriteError> {
    let VideoBatch {
        videos,
        mut notifications,
        mut tracking,
        watermark,
    } = batch;
    validate::shorts(&videos, &notifications)?;
    outbox::drop_known_shorts(querier, &mut notifications, &mut tracking).await?;
    content::upsert_videos(querier, &videos).await?;
    derive::canonicalize_shorts(&mut notifications, &mut tracking);
    let detected_at = canonical(SystemTime::now());
    let sources = derive::short_source_posts(&videos, &tracking, detected_at);
    tracking::upsert_source_posts(querier, &sources).await?;
    let artifacts = Artifacts {
        notifications: &notifications,
        tracking,
        watermark: watermark.as_ref(),
    };
    artifacts.persist(querier).await
}

pub async fn persist_community_posts(
    querier: &impl Querier,
    batch: CommunityBatch,
) -> Result<(), WriteError> {
    let CommunityBatch {
        posts,
        notifications,
        tracking,
        watermark,
    } = batch;
    validate::community(&posts, &notifications)?;
    content::upsert_posts(querier, &posts).await?;
    let detected_at = canonical(SystemTime::now());
    let sources = derive::community_source_posts(&posts, &tracking, detected_at);
    tracking::upsert_source_posts(querier, &sources).await?;
    let artifacts = Artifacts {
        notifications: &notifications,
        tracking,
        watermark: watermark.as_ref(),
    };
    artifacts.persist(querier).await
}

struct Artifacts<'a> {
    notifications: &'a [Notification],
    tracking: Vec<Tracking>,
    watermark: Option<&'a Watermark>,
}

impl Artifacts<'_> {
    async fn persist(mut self, querier: &impl Querier) -> Result<(), WriteError> {
        outbox::insert(querier, self.notifications).await?;
        sent_state::reconcile(querier, &mut self.tracking).await?;
        tracking::upsert_tracking(querier, &self.tracking).await?;
        tracking::upsert_alarm_states(querier, &derive::alarm_states(&self.tracking)).await?;
        content::upsert_watermark(querier, self.watermark).await
    }
}
