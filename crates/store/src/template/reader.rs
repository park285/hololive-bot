use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock, Weak};
use std::time::Duration;

use templates_sqlite::{Error, Snapshot, TemplateReader};
use tokio::sync::Mutex;
use tokio::task::spawn_blocking;

use super::{bundle::check_entries, engine::contract};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    changed: (i64, i64),
}

impl Stamp {
    async fn read(directory: &Path) -> Result<Self, Error> {
        let path = directory.join("templates.snapshot.json");
        let info = spawn_blocking(move || path.symlink_metadata()).await??;
        if !info.is_file() {
            return Err(Error::SnapshotFile);
        }
        Ok(Self {
            device: info.dev(),
            inode: info.ino(),
            size: info.len(),
            changed: (info.ctime(), info.ctime_nsec()),
        })
    }
}

pub(super) async fn validate_snapshot(snapshot: Arc<Snapshot>) -> Result<(), Error> {
    spawn_blocking(move || check_entries(snapshot.bundle()))
        .await?
        .map_err(|error| {
            tracing::error!(%error, "invalid hololive template publication");
            Error::InvalidSnapshot
        })
}

const LOAD_ATTEMPTS: usize = 3;
const LOAD_RETRY_DELAY: Duration = Duration::from_millis(25);

#[derive(Debug)]
pub(super) struct Reader {
    directory: PathBuf,
    active: RwLock<Arc<Snapshot>>,
    stamp: Mutex<Stamp>,
    failures: AtomicU64,
}

impl Reader {
    async fn load_stable(directory: &Path) -> Result<(Stamp, Arc<Snapshot>), Error> {
        for attempt in 0..LOAD_ATTEMPTS {
            let stamp = Stamp::read(directory).await?;
            let snapshot = TemplateReader::open(directory, contract()?)
                .await?
                .snapshot();
            validate_snapshot(Arc::clone(&snapshot)).await?;
            if Stamp::read(directory).await? == stamp {
                return Ok((stamp, snapshot));
            }
            if attempt + 1 < LOAD_ATTEMPTS {
                tokio::time::sleep(LOAD_RETRY_DELAY).await;
            }
        }
        Err(Error::InvalidSnapshot)
    }

    pub(super) async fn open(directory: &Path) -> Result<Arc<Self>, Error> {
        let (stamp, snapshot) = Self::load_stable(directory).await?;
        let reader = Arc::new(Self {
            directory: directory.to_owned(),
            active: RwLock::new(snapshot),
            stamp: Mutex::new(stamp),
            failures: AtomicU64::new(0),
        });
        tokio::spawn(Self::watch(Arc::downgrade(&reader)));
        Ok(reader)
    }

    async fn watch(weak: Weak<Self>) {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let Some(reader) = weak.upgrade() else { break };
            if let Err(error) = reader.refresh().await {
                tracing::warn!(%error, "keeping previous hololive template publication");
            }
        }
    }

    pub(super) fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&self.active.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub(super) fn refresh_failures(&self) -> u64 {
        self.failures.load(Ordering::Relaxed)
    }

    pub(super) async fn refresh(&self) -> Result<i64, Error> {
        self.update().await.inspect_err(|_| {
            self.failures.fetch_add(1, Ordering::Relaxed);
        })
    }

    async fn update(&self) -> Result<i64, Error> {
        let mut previous = self.stamp.lock().await;
        let stamp = Stamp::read(&self.directory).await?;
        let current = self.snapshot();
        if *previous == stamp {
            return Ok(current.generation);
        }
        let (stamp, next) = Self::load_stable(&self.directory).await?;
        let generation = next.generation;
        if generation < current.generation {
            return Err(Error::Conflict {
                expected: current.generation,
                actual: generation,
            });
        }
        if generation == current.generation && current.bundle() != next.bundle() {
            return Err(Error::InvalidSnapshot);
        }
        *self.active.write().unwrap_or_else(PoisonError::into_inner) = next;
        *previous = stamp;
        Ok(generation)
    }
}
