use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_shared::member::{self, Roster};
use hololive_shared::postgres::Pool;
use tokio::sync::Mutex;

#[cfg(test)]
mod tests;

const ROSTER_TTL: Duration = Duration::from_mins(5);

#[derive(Debug)]
struct Loaded {
    at: Instant,
    roster: Arc<Roster>,
}

#[derive(Debug)]
pub struct Directory {
    pool: Pool,
    ttl: Duration,
    loaded: Mutex<Option<Loaded>>,
}

impl Directory {
    pub fn new(pool: Pool) -> Self {
        Self::with_ttl(pool, ROSTER_TTL)
    }

    pub fn with_ttl(pool: Pool, ttl: Duration) -> Self {
        Self {
            pool,
            ttl,
            loaded: Mutex::new(None),
        }
    }

    pub async fn roster(&self) -> Result<Arc<Roster>, member::Error> {
        let mut loaded = self.loaded.lock().await;
        if let Some(current) = loaded.as_ref()
            && current.at.elapsed() < self.ttl
        {
            return Ok(Arc::clone(&current.roster));
        }
        let roster = Arc::new(Roster::load(&self.pool).await?);
        *loaded = Some(Loaded {
            at: Instant::now(),
            roster: Arc::clone(&roster),
        });
        Ok(roster)
    }

    pub async fn invalidate(&self) {
        *self.loaded.lock().await = None;
    }
}

pub fn format(names: &[String]) -> String {
    names.join(", ")
}
