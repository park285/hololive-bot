use super::*;

impl PgBroadcastHistoryStore {
    pub(in super::super) const fn with_budget(pool: Pool, query_budget: Duration) -> Self {
        Self { pool, query_budget }
    }
}
