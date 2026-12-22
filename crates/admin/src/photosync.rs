use hololive_db::postgres;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::time::Duration;
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

mod repository;
mod retry;
#[cfg(test)]
mod tests;

pub use repository::Repository;
pub use retry::Attempts;

pub const SYNC_INTERVAL: Duration = Duration::from_hours(7 * 24);
pub const STALE_THRESHOLD: Duration = Duration::from_hours(7 * 24);
pub const INITIAL_SYNC_DELAY: Duration = Duration::from_secs(10);
const PHOTO_SIZE_SUFFIXES: [&str; 5] = ["=s88", "=s240", "=s800", "=s176", "=s68"];
const UPGRADED_SIZE: &str = "=s1024";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{action}")]
    Db {
        action: &'static str,
        #[source]
        source: postgres::Error,
    },
    #[error("fetch hololive channel photos")]
    Photos(#[source] hololive_holodex::Error),
    #[error("update photos for {failed} of {total} targets")]
    Updates { failed: usize, total: usize },
}

pub trait Photos: Sync {
    fn channel_photos(
        &self,
    ) -> impl Future<Output = Result<HashMap<String, String>, hololive_holodex::Error>> + Send;
}

impl Photos for hololive_holodex::Provider {
    async fn channel_photos(&self) -> Result<HashMap<String, String>, hololive_holodex::Error> {
        Self::channel_photos(self).await
    }
}

impl<P: Photos + Send> Photos for std::sync::Arc<P> {
    async fn channel_photos(&self) -> Result<HashMap<String, String>, hololive_holodex::Error> {
        (**self).channel_photos().await
    }
}

pub trait PhotosUpdated: Sync {
    fn photos_updated(&self, channel_ids: &[String]) -> impl Future<Output = ()> + Send;
}

impl PhotosUpdated for () {
    async fn photos_updated(&self, _channel_ids: &[String]) {}
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Synced {
    pub targets: usize,
    pub updated: Vec<String>,
}

pub struct Service<P, U> {
    photos: P,
    members: Repository,
    updated: U,
    interval: Duration,
    stale: Duration,
}

impl<P: Photos, U: PhotosUpdated> Service<P, U> {
    pub const fn new(photos: P, members: Repository, updated: U) -> Self {
        Self {
            photos,
            members,
            updated,
            interval: SYNC_INTERVAL,
            stale: STALE_THRESHOLD,
        }
    }

    pub async fn run(&self, shutdown: CancellationToken) {
        tracing::info!(interval = ?self.interval, stale_threshold = ?self.stale, "Starting photo sync service");
        tracing::debug!(delay = ?INITIAL_SYNC_DELAY, "Waiting before initial sync to avoid API contention");
        if !retry::pause(&shutdown, INITIAL_SYNC_DELAY).await {
            return;
        }
        retry::run(&shutdown, self.interval, || self.sync_once()).await;
        tracing::info!("Photo sync service stopped");
    }

    pub async fn run_owned(self, shutdown: CancellationToken) {
        self.run(shutdown).await;
    }

    async fn sync_once(&self) -> Result<(), Error> {
        self.sync().await.map(drop)
    }

    pub async fn sync_with_retry(&self, shutdown: &CancellationToken) -> Attempts {
        retry::Backoff::default()
            .retried(shutdown, || self.sync_once())
            .await
    }

    pub async fn sync(&self) -> Result<Synced, Error> {
        let now = OffsetDateTime::now_utc();
        let targets = self.members.needing_sync(now - self.stale).await?;
        if targets.is_empty() {
            tracing::debug!("No members need photo sync");
            return Ok(Synced::default());
        }
        tracing::info!(target_count = targets.len(), "Syncing photos from Holodex");
        let photos = self.photos.channel_photos().await.map_err(Error::Photos)?;
        let (updated, failed) = self.store(&targets, &photos, now).await;
        if !updated.is_empty() {
            self.updated.photos_updated(&updated).await;
        }
        let total = targets.len();
        if failed > 0 {
            return Err(Error::Updates { failed, total });
        }
        Ok(Synced {
            targets: total,
            updated,
        })
    }

    async fn store(
        &self,
        targets: &[String],
        photos: &HashMap<String, String>,
        now: OffsetDateTime,
    ) -> (Vec<String>, usize) {
        let members = &self.members;
        let (updated, failed) = update_each(targets, photos, |channel_id, photo| async move {
            members.update_photo(channel_id, &photo, now).await
        })
        .await;
        tracing::info!(
            success = updated.len(),
            failed,
            total = targets.len(),
            "Photo sync completed"
        );
        (updated, failed)
    }
}

async fn update_each<'a, E: fmt::Display, F: Future<Output = Result<u64, E>>>(
    targets: &'a [String],
    photos: &HashMap<String, String>,
    mut update: impl FnMut(&'a str, String) -> F,
) -> (Vec<String>, usize) {
    let mut updated = Vec::with_capacity(targets.len());
    let mut seen = HashSet::with_capacity(targets.len());
    let mut failed = 0;
    for channel_id in targets {
        if !seen.insert(channel_id.as_str()) {
            continue;
        }
        let Some(photo) = photos.get(channel_id) else {
            tracing::debug!(channel_id, "No photo found for channel");
            continue;
        };
        match update(channel_id, upgrade_resolution(photo)).await {
            Ok(0) => tracing::debug!(channel_id, "Photo target no longer exists"),
            Ok(_) => updated.push(channel_id.clone()),
            Err(error) => {
                tracing::warn!(channel_id, %error, "Failed to update photo");
                failed += 1;
            }
        }
    }
    (updated, failed)
}

pub fn upgrade_resolution(photo_url: &str) -> String {
    PHOTO_SIZE_SUFFIXES
        .iter()
        .find(|size| photo_url.contains(*size))
        .map_or_else(
            || photo_url.to_owned(),
            |size| photo_url.replacen(size, UPGRADED_SIZE, 1),
        )
}
