use std::future::Future;
use std::time::{Duration, Instant, SystemTime};

use hololive_bot_commands::broadcasttype::Type;
use hololive_shared::postgres::{self, Pool, Querier, Statement, ToSql};

const STORE_DEADLINE: Duration = Duration::from_secs(10);

const CANDIDATES_PAGE: Statement = Statement::asset(include_str!("queries/candidates_page.sql"));
const SAVE_DECISION: Statement = Statement::asset(include_str!("queries/save_decision.sql"));

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub video_id: String,
    pub channel_id: String,
    pub title: String,
    pub topic_id: String,
    pub thumbnail_url: String,
    pub sort_at: SystemTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Decided,
    Blocked,
}

impl Outcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Decided => "decided",
            Self::Blocked => "blocked",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredDecision {
    pub video_id: String,
    pub title: String,
    pub outcome: Outcome,
    pub kind: Option<Type>,
    pub confidence: Option<f64>,
    pub model: String,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("query broadcast type decision candidates: {0}")]
    Query(#[source] postgres::Error),
    #[error("save broadcast type decision {video_id}: {source}")]
    Save {
        video_id: String,
        #[source]
        source: postgres::Error,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CandidateQuery<'a> {
    pub since: SystemTime,
    pub ended_before: SystemTime,
    pub cursor_at: Option<SystemTime>,
    pub cursor_video_id: &'a str,
    pub limit: i64,
}

pub trait Store: Send + Sync {
    fn candidates(
        &self,
        query: CandidateQuery<'_>,
    ) -> impl Future<Output = Result<Vec<Candidate>, StoreError>> + Send;

    fn save(
        &self,
        decision: &StoredDecision,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
}

#[derive(Clone, Debug)]
pub struct PgStore {
    pool: Pool,
}

impl PgStore {
    pub const fn new(pool: Pool) -> Self {
        Self { pool }
    }
}

impl Store for PgStore {
    async fn candidates(&self, query: CandidateQuery<'_>) -> Result<Vec<Candidate>, StoreError> {
        let lease = self
            .pool
            .acquire_until(Instant::now() + STORE_DEADLINE)
            .await
            .map_err(StoreError::Query)?;
        let params: [&(dyn ToSql + Sync); 5] = [
            &query.since,
            &query.cursor_at,
            &query.cursor_video_id,
            &query.limit,
            &query.ended_before,
        ];
        let rows = lease
            .query(&CANDIDATES_PAGE, &params)
            .await
            .map_err(StoreError::Query)?;
        let mut page = Vec::with_capacity(rows.len());
        for row in rows {
            let map = |error| StoreError::Query(postgres::Error::Db(error));
            page.push(Candidate {
                video_id: row.try_get(0).map_err(map)?,
                channel_id: row.try_get(1).map_err(map)?,
                title: row.try_get(2).map_err(map)?,
                topic_id: row.try_get(3).map_err(map)?,
                thumbnail_url: row.try_get(4).map_err(map)?,
                sort_at: row.try_get(5).map_err(map)?,
            });
        }
        Ok(page)
    }

    async fn save(&self, decision: &StoredDecision) -> Result<(), StoreError> {
        let lease = self
            .pool
            .acquire_until(Instant::now() + STORE_DEADLINE)
            .await
            .map_err(|source| StoreError::Save {
                video_id: decision.video_id.clone(),
                source,
            })?;
        let outcome = decision.outcome.as_str();
        let kind = decision.kind.map(Type::code);
        let params: [&(dyn ToSql + Sync); 6] = [
            &decision.video_id,
            &decision.title,
            &outcome,
            &kind,
            &decision.confidence,
            &decision.model,
        ];
        lease
            .execute(&SAVE_DECISION, &params)
            .await
            .map_err(|source| StoreError::Save {
                video_id: decision.video_id.clone(),
                source,
            })?;
        Ok(())
    }
}
