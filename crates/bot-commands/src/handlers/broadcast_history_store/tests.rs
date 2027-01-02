use super::*;

impl PgBroadcastHistoryStore {
    pub(in super::super) const fn with_budget(pool: Pool, query_budget: Duration) -> Self {
        Self {
            pool,
            query_budget,
            min_decision_confidence: MIN_DECISION_CONFIDENCE,
        }
    }

    pub(in super::super) const fn with_min_decision_confidence(
        mut self,
        min_decision_confidence: f64,
    ) -> Self {
        self.min_decision_confidence = min_decision_confidence;
        self
    }
}
