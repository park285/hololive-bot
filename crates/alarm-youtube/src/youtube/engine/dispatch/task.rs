use std::sync::Arc;
use std::time::Instant;

use hololive_model::youtube::contentid::LogicalKey;
use hololive_shared::privacylog::identifier_token;
use hololive_store::iris::{self, Prepared};
use hololive_store::kakaoroom::RoomLister;

use super::{
    Formatted, Meta, RETRY_NOW, Rows, Started, Tally, Unit, dedupe_keys, iris_route, mode_of,
    same_members, store_route,
};
use crate::kv::Kv;
use crate::requestid::outbox_request_id;
use crate::youtube::engine::audit::{self, Mode};
use crate::youtube::engine::classify::{
    AuditReason, REASON_FORMAT, REASON_MESSAGE, REASON_PRE_SEND_CLAIM, REASON_REQUEST, SendFailure,
    SendState,
};
use crate::youtube::engine::format::Message;
use crate::youtube::engine::{Claimed, Engine};
use crate::youtube::lifecycle::Failure;
use crate::youtube::payload::deliverable;
use crate::youtube::store::{
    ApplyError, ApplyOutcome, ApplyResult, Delivery, FailureCause, FrozenRequest, MAX_GENERATION,
    Outbox, RequestDraft,
};

mod attempt;
mod outcome;

use attempt::ProviderAttempt;

pub(super) struct Task<K, L> {
    pub(super) engine: Engine<K, L>,
    pub(super) formatted: Arc<Formatted>,
    pub(super) meta: Meta,
    pub(super) tally: Tally,
}

impl<K: Kv, L: RoomLister + 'static> Task<K, L> {
    pub(super) async fn group(&mut self, frozen: Option<FrozenRequest>, claimed: Claimed) {
        match frozen {
            Some(frozen) => self.frozen(frozen, claimed).await,
            None if claimed.len() == 1 => self.row(claimed).await,
            None => self.unfrozen(claimed).await,
        }
    }

    async fn unfrozen(&mut self, claimed: Claimed) {
        let valid = self.deliverable_members(claimed).await;
        if valid.len() <= 1 {
            for single in valid.singles() {
                self.row(single).await;
            }
            return;
        }
        let members = self.select(valid).await;
        self.claimed_group(members).await;
    }

    async fn deliverable_members(&mut self, claimed: Claimed) -> Claimed {
        let mut valid = Claimed::default();
        for single in claimed.singles() {
            let outbox = &single.outboxes[0];
            if deliverable(outbox.kind, &outbox.content_id, &outbox.payload) {
                valid.push(single.rows[0].clone(), single.outboxes[0].clone());
            } else {
                self.row(single).await;
            }
        }
        valid
    }

    async fn claimed_group(&mut self, members: Claimed) {
        match members.len() {
            0 => {}
            1 => self.single(members).await,
            _ => self.format_group(members).await,
        }
    }

    async fn format_group(&mut self, members: Claimed) {
        let inner = &self.engine.inner;
        let items: Vec<&Outbox> = members.outboxes.iter().collect();
        match self
            .formatted
            .batch
            .grouped(self.meta.kind, &items, &inner.metrics)
            .await
        {
            Ok(message) => self.grouped(members, message).await,
            Err(error) => {
                if self
                    .prepared_failure(&members, (RETRY_NOW, REASON_FORMAT))
                    .await
                {
                    rows_event!(warn, self.meta, Rows::claimed(&members, None); channel_id = %self.meta.channel_id, kind = self.meta.kind.label(), count = members.len(), %error, "Failed to format grouped delivery");
                    self.record_failure(&members, Mode::Grouped, "format message");
                }
            }
        }
    }

    async fn row(&mut self, claimed: Claimed) {
        let members = self.select(claimed).await;
        if members.len() == 1 {
            self.single(members).await;
        }
    }

    async fn select(&mut self, claimed: Claimed) -> Claimed {
        let mut resolved = Claimed::default();
        let mut unresolved = Claimed::default();
        for (row, outbox) in claimed.rows.into_iter().zip(claimed.outboxes) {
            match LogicalKey::for_delivery(
                outbox.kind,
                &outbox.content_id,
                &outbox.payload,
                &row.room_id,
            ) {
                Ok(_) => resolved.push(row, outbox),
                Err(error) => {
                    tracing::warn!(delivery_id = row.id, outbox_id = outbox.id, room_id = %identifier_token(&row.room_id), channel_id = %outbox.channel_id, %error, "Failed to resolve delivery logical identity before send");
                    unresolved.push(row, outbox);
                }
            }
        }
        if unresolved.len() > 0
            && self
                .prepared_failure(&unresolved, (RETRY_NOW, REASON_PRE_SEND_CLAIM))
                .await
        {
            for outbox in &unresolved.outboxes {
                self.tally.fail(outbox.id);
            }
        }
        resolved
    }

    async fn single(&mut self, claimed: Claimed) {
        if let Some(draft) = self.per_room_draft(&claimed).await {
            self.launch(claimed, draft, Mode::PerRoom).await;
        }
    }

    async fn grouped(&mut self, claimed: Claimed, message: Message) {
        let room = self.meta.room_id.clone();
        match self.draft(&room, &message, &claimed.outboxes).await {
            Ok(draft) => self.launch(claimed, draft, Mode::Grouped).await,
            Err(error) => self.draft_failure(&claimed, Mode::Grouped, error).await,
        }
    }

    async fn launch(&mut self, claimed: Claimed, draft: RequestDraft, mode: Mode) {
        let Some(request) = self.freeze(&claimed, draft).await else {
            return;
        };
        if let Some(started) = self.begin(claimed, request).await {
            self.send_started(&started, mode).await;
        }
    }

    async fn send_started(&mut self, started: &Started, mode: Mode) {
        audit::attempt_started(&started.claimed, mode);
        match self.send_frozen(started).await {
            Ok(iris_request_id) => self.complete(started, iris_request_id, mode).await,
            Err(failure) => self.send_failure(started, failure, mode).await,
        }
    }

    async fn frozen_members(
        &mut self,
        frozen: &FrozenRequest,
        claimed: Claimed,
    ) -> Option<Claimed> {
        if claimed.len() != frozen.member_ids.len() {
            self.defer(&claimed.rows).await;
            return None;
        }
        let selected = self.select(claimed).await;
        if same_members(&selected, &frozen.member_ids) {
            return Some(selected);
        }
        self.defer(&selected.rows).await;
        None
    }

    async fn frozen(&mut self, frozen: FrozenRequest, claimed: Claimed) {
        let Some(selected) = self.frozen_members(&frozen, claimed).await else {
            return;
        };
        if let Err(error) = frozen.client_request_id() {
            rows_event!(error, self.meta, Rows::claimed(&selected, Some(&frozen)); %error, "Invalid persisted provider request");
            return;
        }
        let mode = mode_of(&selected);
        if let Some(started) = self.begin(selected, frozen).await {
            self.send_started(&started, mode).await;
        }
    }

    async fn defer(&self, rows: &[Delivery]) {
        let inner = &self.engine.inner;
        for row in rows {
            let applied = inner
                .store
                .defer_follower(row, inner.config.retry_backoff)
                .await;
            inner
                .metrics
                .lifecycle("defer_follower", applied.as_ref(), 1);
            let (outcome, error) = match &applied {
                Ok(result) => (result.outcome, None),
                Err(error) => (error.result.outcome, Some(error.to_string())),
            };
            if outcome != ApplyOutcome::Applied || error.is_some() {
                tracing::warn!(
                    delivery_id = row.id,
                    outcome = outcome.label(),
                    error = error.as_deref(),
                    "Failed to defer incomplete frozen request"
                );
            }
        }
    }

    async fn per_room_draft(&mut self, claimed: &Claimed) -> Option<RequestDraft> {
        let formatted = Arc::clone(&self.formatted);
        let message = self.per_room_message(&formatted, claimed).await?;
        let room = claimed.rows[0].room_id.clone();
        match self.draft(&room, message, &claimed.outboxes).await {
            Ok(draft) => Some(draft),
            Err(error) => {
                self.draft_failure(claimed, Mode::PerRoom, error).await;
                None
            }
        }
    }

    async fn per_room_message<'f>(
        &mut self,
        formatted: &'f Formatted,
        claimed: &Claimed,
    ) -> Option<&'f Message> {
        let outbox_id = claimed.outboxes[0].id;
        if formatted.failures.contains(&outbox_id) {
            if self
                .prepared_failure(claimed, (RETRY_NOW, REASON_FORMAT))
                .await
            {
                self.record_failure(claimed, Mode::PerRoom, "format message");
            }
            return None;
        }
        let message = formatted.messages.get(&outbox_id);
        if message.is_none()
            && self
                .prepared_failure(claimed, (RETRY_NOW, REASON_MESSAGE))
                .await
        {
            self.tally.fail(outbox_id);
        }
        message
    }

    async fn draft_failure(&mut self, claimed: &Claimed, mode: Mode, error: &str) {
        if !self
            .prepared_failure(claimed, (Failure::Permanent, REASON_REQUEST))
            .await
        {
            return;
        }
        match mode {
            Mode::PerRoom => {
                let row = &claimed.rows[0];
                tracing::warn!(delivery_id = row.id, outbox_id = claimed.outboxes[0].id, room_id = %identifier_token(&row.room_id), error, "Failed to build per-room delivery request");
            }
            Mode::Grouped => {
                rows_event!(warn, self.meta, Rows::claimed(claimed, None); channel_id = %self.meta.channel_id, kind = self.meta.kind.label(), count = claimed.len(), error, "Failed to build grouped delivery request");
            }
        }
        self.record_failure(claimed, mode, AuditReason::DedupeKey.label());
    }

    async fn draft(
        &self,
        room: &str,
        message: &Message,
        outboxes: &[Outbox],
    ) -> Result<RequestDraft, &'static str> {
        if room.trim().is_empty() {
            return Err("build delivery send request: room id is empty");
        }
        if message.plain.trim().is_empty() || message.rich.trim().is_empty() {
            return Err("build delivery send request: message is empty");
        }
        let dedupe_keys = dedupe_keys(outboxes)?;
        let keys: Vec<&str> = dedupe_keys.iter().map(String::as_str).collect();
        let prepared = self
            .engine
            .inner
            .sender
            .prepare(room, &message.plain, &message.rich)
            .await;
        Ok(RequestDraft {
            base_id: outbox_request_id(room, &keys),
            room_id: room.to_owned(),
            message: prepared.body,
            route: store_route(prepared.route),
            dedupe_keys,
        })
    }

    async fn freeze(&self, claimed: &Claimed, draft: RequestDraft) -> Option<FrozenRequest> {
        let frozen = match self
            .engine
            .inner
            .store
            .freeze_request(&claimed.rows, draft)
            .await
        {
            Ok(frozen) => frozen,
            Err(error) => {
                rows_event!(error, self.meta, Rows::claimed(claimed, None); %error, "Failed to freeze delivery request; preserving preparation");
                return None;
            }
        };
        if let Err(error) = frozen.client_request_id() {
            rows_event!(error, self.meta, Rows::claimed(claimed, Some(&frozen)); %error, "Invalid frozen delivery request");
            return None;
        }
        Some(frozen)
    }

    async fn begin(&mut self, claimed: Claimed, request: FrozenRequest) -> Option<Started> {
        let at = Instant::now();
        let inner = &self.engine.inner;
        let applied = inner
            .store
            .begin_sending(&claimed.rows, &claimed.outboxes)
            .await;
        let unit = Unit {
            rows: Rows::claimed(&claimed, Some(&request)),
            send_state: SendState::NotSent,
        };
        let operation = match applied {
            Ok(applied) => self
                .confirmed("begin_sending", Ok(applied.result), &unit)
                .then_some(applied.value),
            Err(error) => {
                self.confirmed("begin_sending", Err(error), &unit);
                None
            }
        }?;
        Some(Started {
            claimed,
            request,
            operation,
            at,
        })
    }

    fn confirmed(
        &mut self,
        operation: &'static str,
        outcome: Result<ApplyResult, ApplyError>,
        unit: &Unit<'_>,
    ) -> bool {
        let count = unit.rows.claimed.len();
        self.engine
            .inner
            .metrics
            .lifecycle(operation, outcome.as_ref(), count);
        let (outcome, error) = match outcome {
            Ok(result) if result.outcome == ApplyOutcome::Applied => {
                self.tally.touched.extend(result.touched_outbox_ids);
                return true;
            }
            Ok(result) => (result.outcome, None),
            Err(error) => (error.result.outcome, Some(error)),
        };
        rows_event!(
            error, self.meta, unit.rows;
            operation,
            outcome = outcome.label(),
            delivery_count = count,
            send_state = unit.send_state.label(),
            error = error.as_ref().map(tracing::field::display),
            "YouTube delivery lifecycle transition was not confirmed"
        );
        false
    }

    async fn prepared_failure(
        &mut self,
        claimed: &Claimed,
        cause: (Failure, &'static str),
    ) -> bool {
        let (failure, reason) = cause;
        let applied = self
            .engine
            .inner
            .store
            .apply_prepared_failure(
                &claimed.rows,
                &claimed.outboxes,
                FailureCause { failure, reason },
            )
            .await;
        let unit = Unit {
            rows: Rows::claimed(claimed, None),
            send_state: SendState::NotSent,
        };
        self.confirmed("prepared_failure", applied, &unit)
    }

    async fn started_failure(
        &mut self,
        started: &Started,
        cause: (Failure, &'static str),
        send_state: SendState,
    ) -> bool {
        let (failure, reason) = cause;
        let applied = self
            .engine
            .inner
            .store
            .apply_started_failure(&started.operation, FailureCause { failure, reason })
            .await;
        self.confirmed("provider_failure", applied, &started.unit(send_state))
    }

    async fn send(&self, request: &FrozenRequest) -> Result<String, SendFailure> {
        if request.room_id.trim().is_empty() {
            return Err(SendFailure::Invalid(
                "send delivery message: room id is empty",
            ));
        }
        if request.message.trim().is_empty() {
            return Err(SendFailure::Invalid(
                "send delivery message: message is empty",
            ));
        }
        if request.dedupe_keys.is_empty()
            || request.dedupe_keys.iter().any(|key| key.trim().is_empty())
        {
            return Err(SendFailure::Invalid(
                "send delivery message: dedupe keys are empty",
            ));
        }
        let client_request_id = request.client_request_id().map_err(|_| {
            SendFailure::Invalid("send frozen delivery: client request id required")
        })?;
        let prepared = Prepared {
            route: iris_route(request.route),
            body: request.message.clone(),
        };
        let inner = &self.engine.inner;
        let timeout = inner.config.send_timeout;
        let attempt = ProviderAttempt::begin(&inner.instrumentation);
        let sent = tokio::time::timeout(
            timeout,
            inner
                .sender
                .send(&request.room_id, &prepared, &client_request_id),
        )
        .await;
        attempt.finish(&sent);
        sent.map_err(|_| SendFailure::TimedOut(timeout))?
            .map_err(SendFailure::Provider)
    }

    async fn send_frozen(&self, started: &Started) -> Result<String, SendFailure> {
        let error = match self.send(&started.request).await {
            Ok(iris_request_id) => return Ok(iris_request_id),
            Err(SendFailure::Provider(error)) => error,
            Err(failure) => return Err(failure),
        };
        if error.outcome() != iris::Outcome::Failed || !error.reissuable() {
            return Err(SendFailure::Provider(error));
        }
        let max_retries = i64::from(self.engine.inner.config.max_retries);
        if started.request.generation >= MAX_GENERATION
            || i64::from(started.operation.attempt_count()) + 1 >= max_retries
        {
            return Err(SendFailure::GenerationsExhausted(error));
        }
        match self
            .engine
            .inner
            .store
            .advance_request_generation(&started.operation, started.request.clone())
            .await
        {
            Ok(_) => Err(SendFailure::Reissued(error)),
            Err(store) => Err(SendFailure::Unsaved {
                send: error,
                store: Box::new(store),
            }),
        }
    }
}
