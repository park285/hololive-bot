use std::collections::HashMap;
use std::error::Error as StdError;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{PoisonError, RwLock};
use std::time::{Duration, Instant};

use iris_client::{Client, RoomSummary};

use crate::postgres::{self, Pool, Querier, Statement};

#[cfg(test)]
mod tests;

const GET: Statement = Statement::asset(include_str!("kakaoroom/queries/get.sql"));
const UPSERT: Statement = Statement::asset(include_str!("kakaoroom/queries/upsert.sql"));
const UPSERT_BATCH: Statement =
    Statement::asset(include_str!("kakaoroom/queries/upsert_batch.sql"));
const RESUME: Statement = Statement::asset(include_str!("kakaoroom/queries/resume.sql"));
const DEADLINE: Duration = Duration::from_secs(5);
const REFRESH_COOLDOWN: Duration = Duration::from_secs(30);
const MAX_CACHE_ENTRIES: usize = 4096;

pub type ListError = Box<dyn StdError + Send + Sync>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub room_id: String,
    pub room_type: String,
    pub room_link_id: String,
}

impl Facts {
    pub fn new(room_id: &str, room_type: &str, room_link_id: &str) -> Self {
        Self {
            room_id: room_id.trim().to_owned(),
            room_type: room_type.trim().to_owned(),
            room_link_id: room_link_id.trim().to_owned(),
        }
    }

    pub fn open_chat(&self) -> bool {
        !self.room_link_id.trim().is_empty()
            || self.room_type.trim().to_uppercase().starts_with('O')
    }

    pub fn from_summary(summary: &RoomSummary) -> Self {
        let link = summary
            .link_id
            .filter(|id| *id > 0)
            .map(|id| id.to_string())
            .or_else(|| summary.link_url.as_deref().map(|url| url.trim().to_owned()))
            .unwrap_or_default();
        Self {
            room_id: summary.chat_id.to_string(),
            room_type: summary
                .kind
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            room_link_id: link,
        }
    }

    const fn known(&self) -> bool {
        !self.room_type.is_empty() || !self.room_link_id.is_empty()
    }
}

pub trait RoomLister: Send + Sync {
    fn rooms(&self) -> impl Future<Output = Result<Vec<Facts>, ListError>> + Send;
}

impl RoomLister for Client {
    async fn rooms(&self) -> Result<Vec<Facts>, ListError> {
        let listed = self.get_rooms().await?;
        Ok(listed.rooms.iter().map(Facts::from_summary).collect())
    }
}

#[derive(Default)]
struct RefreshState {
    succeeded: bool,
    refreshed_at: Option<Instant>,
}

pub struct Catalog<L> {
    pool: Pool,
    lister: Option<L>,
    cache: RwLock<HashMap<String, Facts>>,
    refreshing: tokio::sync::Mutex<RefreshState>,
    refreshes: AtomicU64,
}

impl<L: RoomLister> Catalog<L> {
    pub fn new(pool: Pool, lister: Option<L>) -> Self {
        Self {
            pool,
            lister,
            cache: RwLock::new(HashMap::new()),
            refreshing: tokio::sync::Mutex::new(RefreshState::default()),
            refreshes: AtomicU64::new(0),
        }
    }

    pub async fn observe(&self, room_id: &str, room_type: &str, room_link_id: &str) {
        let facts = Facts::new(room_id, room_type, room_link_id);
        if facts.room_id.is_empty() {
            return;
        }
        self.resume_delivery(&facts.room_id).await;
        if !facts.known() {
            return;
        }
        self.remember(facts.clone());
        if let Err(error) = self.upsert(&facts).await {
            tracing::warn!(%error, "observe kakao room failed");
        }
    }

    async fn resume_delivery(&self, room_id: &str) {
        match self.resume(room_id).await {
            Ok(true) => tracing::info!("kakao room delivery resumed after an observed message"),
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "resume kakao room delivery failed"),
        }
    }

    pub async fn open_chat(&self, room_id: &str) -> bool {
        self.lookup(room_id.trim())
            .await
            .is_some_and(|facts| facts.open_chat())
    }

    async fn lookup(&self, room_id: &str) -> Option<Facts> {
        if room_id.is_empty() {
            return None;
        }
        if let Some(facts) = self.cached(room_id) {
            return Some(facts);
        }
        match self.stored(room_id).await {
            Ok(Some(facts)) => {
                self.remember(facts.clone());
                return Some(facts);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "load kakao room failed");
                return None;
            }
        }
        if self.refresh(room_id).await {
            if let Some(facts) = self.cached(room_id) {
                return Some(facts);
            }
            if self.cache_full()
                && let Ok(Some(facts)) = self.stored(room_id).await
            {
                self.remember(facts.clone());
                return Some(facts);
            }
        }
        None
    }

    async fn refresh(&self, target: &str) -> bool {
        let Some(lister) = &self.lister else {
            return false;
        };
        let seen = self.refreshes.load(Ordering::Acquire);
        let mut state = self.refreshing.lock().await;
        if self.refreshes.load(Ordering::Acquire) != seen {
            return state.succeeded;
        }
        if state
            .refreshed_at
            .is_some_and(|at| at.elapsed() < REFRESH_COOLDOWN)
        {
            return state.succeeded;
        }
        let deadline = Instant::now() + DEADLINE;
        state.succeeded =
            tokio::time::timeout_at(deadline.into(), self.reload(lister, deadline, target))
                .await
                .is_ok_and(|reloaded| reloaded);
        state.refreshed_at = Some(Instant::now());
        self.refreshes.fetch_add(1, Ordering::AcqRel);
        state.succeeded
    }

    async fn reload(&self, lister: &L, deadline: Instant, target: &str) -> bool {
        let rooms = match lister.rooms().await {
            Ok(rooms) => rooms,
            Err(error) => {
                tracing::warn!(
                    error = &*error as &(dyn StdError + 'static),
                    "list kakao rooms failed"
                );
                return false;
            }
        };
        let valid: Vec<Facts> = rooms
            .into_iter()
            .filter(|facts| !facts.room_id.is_empty() && facts.known())
            .collect();
        self.remember_batch(&valid, target);
        if !valid.is_empty()
            && let Err(error) = self.upsert_batch_until(&valid, deadline).await
        {
            tracing::warn!(%error, "store kakao rooms failed");
        }
        true
    }

    async fn stored(&self, room_id: &str) -> Result<Option<Facts>, postgres::Error> {
        let lease = self.pool.acquire_until(Instant::now() + DEADLINE).await?;
        let row = lease.query_opt(&GET, &[&room_id]).await?;
        row.map(|row| {
            let text = |index| row.try_get::<_, String>(index).map_err(postgres::Error::Db);
            Ok(Facts {
                room_id: text(0)?,
                room_type: text(1)?,
                room_link_id: text(2)?,
            })
        })
        .transpose()
    }

    async fn upsert(&self, facts: &Facts) -> Result<(), postgres::Error> {
        let lease = self.pool.acquire_until(Instant::now() + DEADLINE).await?;
        lease
            .execute(
                &UPSERT,
                &[&facts.room_id, &facts.room_type, &facts.room_link_id],
            )
            .await?;
        Ok(())
    }

    async fn upsert_batch_until(
        &self,
        rooms: &[Facts],
        deadline: Instant,
    ) -> Result<(), postgres::Error> {
        let room_ids: Vec<&str> = rooms.iter().map(|facts| facts.room_id.as_str()).collect();
        let room_types: Vec<&str> = rooms.iter().map(|facts| facts.room_type.as_str()).collect();
        let room_link_ids: Vec<&str> = rooms
            .iter()
            .map(|facts| facts.room_link_id.as_str())
            .collect();
        let lease = self.pool.acquire_until(deadline).await?;
        lease
            .execute(&UPSERT_BATCH, &[&room_ids, &room_types, &room_link_ids])
            .await?;
        Ok(())
    }

    async fn resume(&self, room_id: &str) -> Result<bool, postgres::Error> {
        let lease = self.pool.acquire_until(Instant::now() + DEADLINE).await?;
        Ok(lease.query_opt(&RESUME, &[&room_id]).await?.is_some())
    }

    fn remember(&self, facts: Facts) {
        let mut cache = self.cache.write().unwrap_or_else(PoisonError::into_inner);
        if cache.len() >= MAX_CACHE_ENTRIES && !cache.contains_key(&facts.room_id) {
            cache.clear();
        }
        cache.insert(facts.room_id.clone(), facts);
    }

    fn remember_batch(&self, rooms: &[Facts], target: &str) {
        let mut cache = self.cache.write().unwrap_or_else(PoisonError::into_inner);
        if cache.len() + rooms.len() > MAX_CACHE_ENTRIES {
            cache.clear();
        }
        for facts in rooms {
            if cache.len() < MAX_CACHE_ENTRIES || cache.contains_key(&facts.room_id) {
                cache.insert(facts.room_id.clone(), facts.clone());
            }
        }
        if !cache.contains_key(target)
            && let Some(found) = rooms.iter().rfind(|facts| facts.room_id == target)
        {
            if cache.len() >= MAX_CACHE_ENTRIES
                && let Some(evict) = cache.keys().next().cloned()
            {
                cache.remove(&evict);
            }
            cache.insert(found.room_id.clone(), found.clone());
        }
    }

    fn cache_full(&self) -> bool {
        self.cache
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
            >= MAX_CACHE_ENTRIES
    }

    fn cached(&self, room_id: &str) -> Option<Facts> {
        self.cache
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(room_id)
            .cloned()
    }
}
