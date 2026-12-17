use std::sync::Arc;
use std::time::Duration;

use hololive_api_shared::officialidentity::Directory;
use hololive_shared::holodex;
use hololive_shared::member::Roster;
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, MissedTickBehavior, interval_at};
use tokio_util::sync::CancellationToken;

use crate::config::AdminPlaneConfig;
use crate::photosync::{self, PhotosUpdated};

use super::{CardDataChange, Dependencies, OnCardDataChanged};

const ROSTER_REFRESH_INTERVAL: Duration = Duration::from_mins(5);

pub struct AdminPhotosUpdated {
    pub directory: Arc<Directory>,
    pub roster_notify: Arc<Notify>,
    pub on_card_data_changed: Option<OnCardDataChanged>,
}

impl PhotosUpdated for AdminPhotosUpdated {
    async fn photos_updated(&self, channel_ids: &[String]) {
        self.directory.invalidate().await;
        self.roster_notify.notify_one();
        if let Some(callback) = &self.on_card_data_changed {
            callback(CardDataChange::profile_channels(channel_ids.to_vec()));
        }
    }
}

pub struct RosterBridge {
    directory: Arc<Directory>,
    sender: watch::Sender<Option<Arc<Roster>>>,
    notify: Arc<Notify>,
}

impl RosterBridge {
    pub const fn new(
        directory: Arc<Directory>,
        sender: watch::Sender<Option<Arc<Roster>>>,
        notify: Arc<Notify>,
    ) -> Self {
        Self {
            directory,
            sender,
            notify,
        }
    }

    pub async fn seed(&self) {
        self.refresh("initial admin roster seed failed").await;
    }

    pub async fn run(self, shutdown: CancellationToken) {
        let mut ticker = interval_at(
            Instant::now() + ROSTER_REFRESH_INTERVAL,
            ROSTER_REFRESH_INTERVAL,
        );
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                () = self.notify.notified() => {
                    self.refresh("admin roster refresh failed").await;
                }
                _ = ticker.tick() => {
                    self.refresh("periodic admin roster refresh failed").await;
                }
            }
        }
    }

    async fn refresh(&self, message: &'static str) {
        match self.directory.roster().await {
            Ok(roster) => {
                self.sender.send_replace(Some(roster));
            }
            Err(error) => {
                tracing::warn!(%error, "{message}");
            }
        }
    }
}

pub type AdminPhotoSync = photosync::Service<Arc<holodex::Provider>, AdminPhotosUpdated>;

pub fn build_photo_sync(
    config: &AdminPlaneConfig,
    deps: &Dependencies,
    directory: Arc<Directory>,
    roster_notify: Arc<Notify>,
) -> Option<AdminPhotoSync> {
    if !config.ingestion.photo_sync_enabled {
        return None;
    }
    let updated = AdminPhotosUpdated {
        directory,
        roster_notify,
        on_card_data_changed: deps.on_card_data_changed.clone(),
    };
    let members = photosync::Repository::new(deps.pool.clone());
    Some(photosync::Service::new(
        Arc::clone(&deps.holodex),
        members,
        updated,
    ))
}
