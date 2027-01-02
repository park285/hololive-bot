use std::collections::HashMap;
use std::sync::Arc;

use hololive_alarm_core::kv::Kv;
use hololive_shared::privacylog::identifier_token;
use hololive_store::kakaoroom::RoomLister;

use super::super::Task;
use crate::youtube::engine::Claimed;
use crate::youtube::engine::audit::{self, Mode, Sent};
use crate::youtube::engine::classify::{SendFailure, SendState, Verdict};
use crate::youtube::engine::dispatch::{Rows, Started};
use crate::youtube::engine::metrics::Fallback;
use crate::youtube::lifecycle::Failure;
use crate::youtube::store::{FrozenRequest, HandoffAdmission};

impl<K: Kv, L: RoomLister + 'static> Task<K, L> {
    pub(super) async fn complete(
        &mut self,
        started: &Started,
        iris_request_id: String,
        mode: Mode,
    ) {
        let inner = &self.engine.inner;
        let unit = started.unit(SendState::admitted(&iris_request_id));
        let admission = HandoffAdmission {
            base_id: started.request.base_id.clone(),
            generation: started.request.generation,
            iris_request_id,
            horizon: inner.config.handoff_horizon,
        };
        let applied = inner
            .store
            .complete_sent(&started.operation, &admission)
            .await;
        let owners = unit.rows.claimed.len();
        let outcome = applied
            .as_ref()
            .map_or_else(|error| error.result.outcome, |result| result.outcome);
        if !self.confirmed("complete_sent", applied, &unit) {
            return;
        }
        self.engine
            .inner
            .metrics
            .ledger("record_sent", outcome, owners);
        self.record_success(&unit.rows, mode);
    }

    fn record_success(&mut self, rows: &Rows<'_>, mode: Mode) {
        let claimed = rows.claimed;
        match mode {
            Mode::PerRoom => tracing::debug!(
                delivery_id = claimed.rows[0].id,
                outbox_id = claimed.rows[0].outbox_id,
                room_id = identifier_token(&self.meta.room_id),
                "Sent per-room delivery"
            ),
            Mode::Grouped => {
                rows_event!(info, self.meta, rows; channel_id = %self.meta.channel_id, kind = self.meta.kind.into_str(), count = claimed.len(), "Sent grouped delivery");
            }
        }
        audit::result(claimed, mode, Sent::Success);
        for row in &claimed.rows {
            self.tally.sent.push(row.id);
            self.tally.touched.push(row.outbox_id);
        }
    }

    pub(super) fn record_failure(&mut self, claimed: &Claimed, mode: Mode, reason: &str) {
        audit::result(claimed, mode, Sent::Failure(reason));
        for row in &claimed.rows {
            self.tally.fail(row.outbox_id);
        }
    }

    fn log_send_failure(&self, started: &Started, mode: Mode, failure: &SendFailure) {
        let dedupe_keys = started.request.dedupe_keys.len();
        match mode {
            Mode::PerRoom => {
                tracing::warn!(delivery_id = started.claimed.rows[0].id, outbox_id = started.claimed.rows[0].outbox_id, room_id = identifier_token(&self.meta.room_id), dedupe_key.count = dedupe_keys, error = %failure, "Failed to send per-room delivery");
            }
            Mode::Grouped => {
                rows_event!(warn, self.meta, started.rows(); channel_id = %self.meta.channel_id, kind = self.meta.kind.into_str(), count = started.claimed.len(), dedupe_key.count = dedupe_keys, error = %failure, "Failed to send grouped delivery");
            }
        }
    }

    fn record_send_failure(&mut self, started: &Started, mode: Mode, failure: &SendFailure) {
        self.record_failure(&started.claimed, mode, failure.audit_reason().label());
    }

    fn failure_cause(
        &mut self,
        started: &Started,
        failure: &SendFailure,
        mode: Mode,
    ) -> Option<(Failure, &'static str)> {
        if matches!(failure, SendFailure::Reissued(_)) {
            self.tally
                .touched
                .extend(started.operation.touched_outbox_ids());
            self.log_send_failure(started, mode, failure);
            self.record_send_failure(started, mode, failure);
            return None;
        }
        match failure.verdict(&self.engine.inner.metrics) {
            Verdict::Unknown => {
                self.log_unknown(started, mode, failure);
                None
            }
            Verdict::Fail { failure, reason } => Some((failure, reason)),
        }
    }

    pub(super) async fn send_failure(
        &mut self,
        started: &Started,
        failure: SendFailure,
        mode: Mode,
    ) {
        let Some(cause) = self.failure_cause(started, &failure, mode) else {
            return;
        };
        if mode == Mode::Grouped && matches!(cause.0, Failure::Permanent) && failure.falls_back() {
            self.log_fallback(started, &failure);
            self.fallback(started).await;
            return;
        }
        self.fail_started(started, cause, mode, &failure).await;
    }

    async fn per_room_failure(&mut self, started: &Started, failure: SendFailure) {
        if let Some(cause) = self.failure_cause(started, &failure, Mode::PerRoom) {
            self.fail_started(started, cause, Mode::PerRoom, &failure)
                .await;
        }
    }

    async fn fail_started(
        &mut self,
        started: &Started,
        cause: (Failure, &'static str),
        mode: Mode,
        failure: &SendFailure,
    ) {
        self.log_send_failure(started, mode, failure);
        if self.started_failure(started, cause, failure.state()).await {
            self.record_send_failure(started, mode, failure);
        }
    }

    fn log_unknown(&self, started: &Started, mode: Mode, failure: &SendFailure) {
        let dedupe_keys = started.request.dedupe_keys.len();
        match mode {
            Mode::PerRoom => {
                let row = &started.claimed.rows[0];
                tracing::warn!(delivery_id = row.id, outbox_id = row.outbox_id, room_id = %identifier_token(&row.room_id), dedupe_key.count = dedupe_keys, error = %failure, "Per-room delivery send outcome unknown, holding row for stale sending quarantine");
            }
            Mode::Grouped => {
                rows_event!(warn, self.meta, started.rows(); channel_id = %self.meta.channel_id, kind = self.meta.kind.into_str(), count = started.claimed.len(), dedupe_key.count = dedupe_keys, error = %failure, "Grouped delivery send outcome unknown, holding rows for stale sending quarantine");
            }
        }
    }

    fn log_fallback(&self, started: &Started, failure: &SendFailure) {
        rows_event!(warn, self.meta, started.rows(); channel_id = %self.meta.channel_id, kind = self.meta.kind.into_str(), count = started.claimed.len(), dedupe_key.count = started.request.dedupe_keys.len(), error = %failure, "Grouped delivery send failed, falling back to version-fenced individual deliveries");
    }

    async fn fallback_requests(
        &self,
        claimed: &Claimed,
    ) -> Result<Vec<FrozenRequest>, &'static str> {
        let mut requests = Vec::with_capacity(claimed.len());
        for (row, outbox) in claimed.rows.iter().zip(&claimed.outboxes) {
            if self.formatted.failures.contains(&outbox.id) {
                return Err("prepare fallback requests: message unavailable");
            }
            let message = self
                .formatted
                .messages
                .get(&outbox.id)
                .ok_or("prepare fallback requests: build request: message is empty")?;
            let draft = self
                .draft(&row.room_id, message, std::slice::from_ref(outbox))
                .await?;
            let mut request = FrozenRequest::from(draft);
            request.member_ids = vec![row.id];
            requests.push(request);
        }
        Ok(requests)
    }

    async fn fallback(&mut self, started: &Started) {
        let metrics = Arc::clone(&self.engine.inner.metrics);
        let requests = match self.fallback_requests(&started.claimed).await {
            Ok(requests) => requests,
            Err(error) => {
                metrics.fallback(Fallback::PrepareFailed);
                rows_event!(warn, self.meta, started.rows(); error, "Failed to prepare grouped fallback");
                return;
            }
        };
        let frozen = match self
            .engine
            .inner
            .store
            .freeze_fallback_requests(&started.operation, requests)
            .await
        {
            Ok(frozen) => frozen,
            Err(error) => {
                metrics.fallback(Fallback::FreezeFailed);
                rows_event!(error, self.meta, started.rows(); %error, "Failed to freeze grouped fallback");
                return;
            }
        };
        metrics.fallback(Fallback::Started);
        let mut by_owner: HashMap<i64, FrozenRequest> = frozen
            .into_iter()
            .filter_map(|request| request.member_ids.first().copied().map(|id| (id, request)))
            .collect();
        for index in 0..started.claimed.len() {
            let claimed = started.claimed.singleton(index);
            let id = claimed.rows[0].id;
            let (Some(operation), Some(request)) =
                (started.operation.for_delivery(id), by_owner.remove(&id))
            else {
                return;
            };
            let single = Started {
                claimed,
                request,
                operation,
                at: started.at,
            };
            self.fallback_one(&single).await;
        }
    }

    async fn fallback_one(&mut self, started: &Started) {
        let config = &self.engine.inner.config;
        let remaining = config.lock_timeout.saturating_sub(started.at.elapsed());
        let required = config.lease_budget();
        if remaining < required {
            let failure = SendFailure::LeaseBudget {
                remaining,
                required,
            };
            self.per_room_failure(started, failure).await;
            return;
        }
        match self.send_frozen(started).await {
            Ok(iris_request_id) => self.complete(started, iris_request_id, Mode::PerRoom).await,
            Err(failure) => self.per_room_failure(started, failure).await,
        }
    }
}
