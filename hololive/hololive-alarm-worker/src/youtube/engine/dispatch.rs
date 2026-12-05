use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::iris::{self, Prepared};
use hololive_shared::kakaoroom::RoomLister;
use hololive_shared::privacylog::identifier_token;
use time::OffsetDateTime;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::audit::{self, Mode, Sent};
use super::classify::{
    REASON_FORMAT, REASON_MESSAGE, REASON_PRE_SEND_CLAIM, REASON_REQUEST, SendFailure, Verdict,
};
use super::format::Message;
use super::metrics::Fallback;
use super::{Claimed, Engine};
use crate::dispatch::identity::outbox_request_id;
use crate::kv::Kv;
use crate::youtube::contentid::LogicalKey;
use crate::youtube::lifecycle::Failure;
use crate::youtube::payload::deliverable;
use crate::youtube::store::{
    ApplyError, ApplyOutcome, ApplyResult, Delivery, FailureCause, FrozenRequest, HandoffAdmission,
    MAX_GENERATION, Outbox, Prepared as PreparedClaims, RequestDraft, Route, StartedOperation,
    StoreError,
};

const RETRY_NOW: Failure = Failure::Retryable {
    retry_after: std::time::Duration::ZERO,
};

#[derive(Debug, Default)]
pub(super) struct Tally {
    pub sent: Vec<i64>,
    pub failed: usize,
    pub touched: Vec<i64>,
}

impl Tally {
    fn merge(&mut self, other: Self) {
        self.sent.extend(other.sent);
        self.failed += other.failed;
        self.touched.extend(other.touched);
    }

    fn fail(&mut self, outbox_id: i64) {
        self.failed += 1;
        self.touched.push(outbox_id);
    }
}

#[derive(Default)]
struct Formatted {
    messages: HashMap<i64, Message>,
    failures: HashSet<i64>,
}

#[derive(Clone, Debug, Default)]
struct Meta {
    room_id: String,
    channel_id: String,
    kind: OutboxKind,
}

struct Group {
    meta: Meta,
    frozen: Option<FrozenRequest>,
    claimed: Claimed,
}

struct Started {
    claimed: Claimed,
    request: FrozenRequest,
    operation: StartedOperation,
    at: Instant,
}

pub fn dedupe_keys(outboxes: &[Outbox]) -> Result<Vec<String>, &'static str> {
    if outboxes.is_empty() {
        return Err("build delivery send request: outboxes are empty");
    }
    outboxes
        .iter()
        .map(|outbox| {
            audit::dedupe_key(outbox.kind, &outbox.content_id)
                .ok_or("build delivery send request: dedupe key: content id is empty")
        })
        .collect()
}

const fn store_route(route: iris::Route) -> Route {
    match route {
        iris::Route::Text => Route::Text,
        iris::Route::RichText => Route::RichText,
    }
}

const fn iris_route(route: Route) -> iris::Route {
    match route {
        Route::Text => iris::Route::Text,
        Route::RichText => iris::Route::RichText,
    }
}

fn unique(ids: impl IntoIterator<Item = i64>) -> Vec<i64> {
    ids.into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn same_members(claimed: &Claimed, member_ids: &[i64]) -> bool {
    let mut expected = member_ids.to_vec();
    expected.sort_unstable();
    let mut ids = claimed.ids();
    ids.sort_unstable();
    ids == expected
}

const fn mode_of(claimed: &Claimed) -> Mode {
    if claimed.len() == 1 {
        Mode::PerRoom
    } else {
        Mode::Grouped
    }
}

fn group_rows(rows: Vec<Delivery>, outboxes: &HashMap<i64, Outbox>) -> (Vec<Group>, Vec<Delivery>) {
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<Group> = Vec::new();
    let mut orphans = Vec::new();
    for row in rows {
        let Some(outbox) = outboxes.get(&row.outbox_id).cloned() else {
            orphans.push(row);
            continue;
        };
        let key = format!(
            "{}|{}|{}",
            row.room_id,
            outbox.channel_id,
            outbox.kind.label()
        );
        if let Some(&position) = index.get(&key) {
            groups[position].claimed.push(row, outbox);
            continue;
        }
        index.insert(key, groups.len());
        groups.push(Group {
            meta: Meta {
                room_id: row.room_id.clone(),
                channel_id: outbox.channel_id.clone(),
                kind: outbox.kind,
            },
            frozen: None,
            claimed: Claimed::single(row, outbox),
        });
    }
    (groups, orphans)
}

fn frozen_groups(
    rows: &[Delivery],
    outboxes: &HashMap<i64, Outbox>,
    frozen: Vec<FrozenRequest>,
) -> (Vec<Group>, Vec<Delivery>) {
    let mut pending: HashMap<i64, Delivery> =
        rows.iter().map(|row| (row.id, row.clone())).collect();
    let mut groups = Vec::new();
    for request in frozen {
        let mut claimed = Claimed::default();
        for id in &request.member_ids {
            let Some(row) = pending.remove(id) else {
                continue;
            };
            match outboxes.get(&row.outbox_id) {
                Some(outbox) => claimed.push(row, outbox.clone()),
                None => {
                    pending.insert(row.id, row);
                }
            }
        }
        let Some(first) = claimed.outboxes.first() else {
            continue;
        };
        groups.push(Group {
            meta: Meta {
                room_id: request.room_id.clone(),
                channel_id: first.channel_id.clone(),
                kind: first.kind,
            },
            frozen: Some(request),
            claimed,
        });
    }
    let remaining = rows
        .iter()
        .filter(|row| pending.contains_key(&row.id))
        .cloned()
        .collect();
    (groups, remaining)
}

impl<K: Kv, L: RoomLister + 'static> Engine<K, L> {
    pub(super) async fn process_pending(&self) -> usize {
        let rows = match self
            .inner
            .store
            .claim_pending(self.inner.config.batch_size)
            .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::error!(%error, "Failed to claim version-fenced delivery rows");
                return 0;
            }
        };
        if rows.is_empty() {
            return 0;
        }
        let started = Instant::now();
        self.inner.metrics.claimed(rows.len());
        let claimed = rows.len();
        if let Some(tally) = self.dispatch_claimed(rows).await {
            self.finish_dispatch(claimed, tally).await;
        }
        self.inner.metrics.dispatch_duration(started.elapsed());
        claimed
    }

    async fn load_prepared(&self, rows: &[Delivery]) -> Option<(Vec<Outbox>, PreparedClaims)> {
        let store = &self.inner.store;
        let ids = unique(rows.iter().map(|row| row.outbox_id));
        let outboxes = store
            .load_outboxes(&ids)
            .await
            .inspect_err(|error| tracing::error!(%error, delivery_count = rows.len(), "Failed to load outbox rows for version-fenced deliveries; preserving exact claims"))
            .ok()?;
        let prepared = store
            .prepare_claimed(rows, &outboxes)
            .await
            .inspect_err(|error| tracing::error!(%error, delivery_count = rows.len(), "Failed to prepare logical delivery groups; preserving exact claims"))
            .ok()?;
        Some((outboxes, prepared))
    }

    async fn dispatch_claimed(&self, rows: Vec<Delivery>) -> Option<Tally> {
        let (outboxes, prepared) = self.load_prepared(&rows).await?;
        self.inner.metrics.resolutions(&prepared.resolutions);
        for blocked in &prepared.blocked {
            tracing::error!(logical_key_hash = %blocked.key_hash, invariant_reason = blocked.reason.label(), "Blocked invalid logical delivery group");
        }
        let mut tally = Tally {
            touched: prepared.touched_outbox_ids.clone(),
            ..Tally::default()
        };
        if !prepared.active.is_empty() {
            let by_id = outboxes
                .into_iter()
                .map(|outbox| (outbox.id, outbox))
                .collect();
            tally.merge(self.dispatch_rows(prepared.active, by_id).await);
        }
        Some(tally)
    }

    async fn finish_dispatch(&self, claimed: usize, tally: Tally) {
        let touched = unique(tally.touched);
        let aggregate_failures = usize::from(!self.project_and_audit(&touched).await);
        self.inner
            .metrics
            .processed(tally.sent.len(), tally.failed, touched.len());
        tracing::info!(
            delivery_claimed = claimed,
            delivery_sent = tally.sent.len(),
            delivery_failed = tally.failed,
            outbox_touched = touched.len(),
            aggregate_failures,
            "Outbox per-room dispatch completed"
        );
    }

    pub(super) async fn project_and_audit(&self, touched: &[i64]) -> bool {
        if let Err(error) = self.project(touched).await {
            tracing::warn!(%error, "Failed to update outbox aggregate statuses");
            return false;
        }
        if let Err(error) = self.log_finalized(touched).await {
            tracing::warn!(%error, "Failed to log finalized community/shorts outbox results");
        }
        true
    }

    pub(super) async fn log_finalized(&self, outbox_ids: &[i64]) -> Result<(), StoreError> {
        if outbox_ids.is_empty() {
            return Ok(());
        }
        let store = &self.inner.store;
        let mut results = store.load_terminal_results(outbox_ids).await?;
        if results.is_empty() {
            return Ok(());
        }
        let tracked = match store.attach_terminal_tracking(&mut results).await {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(outbox_ids = ?outbox_ids, %error, "YouTube community/shorts final result tracking unavailable");
                false
            }
        };
        let finalized_at = SystemTime::now();
        for result in &results {
            let timing = tracked.then(|| audit::final_timing(result));
            audit::finalized(result, finalized_at, timing);
        }
        Ok(())
    }

    async fn preformat(&self, rows: &[Delivery], outboxes: &HashMap<i64, Outbox>) -> Formatted {
        let ids = unique(rows.iter().map(|row| row.outbox_id));
        let items: Vec<&Outbox> = ids.iter().filter_map(|id| outboxes.get(id)).collect();
        let mut formatted = Formatted::default();
        if items.is_empty() {
            return formatted;
        }
        let now = OffsetDateTime::now_utc();
        let results = match self
            .inner
            .formatter
            .posts(&items, now, &self.inner.metrics)
            .await
        {
            Ok(results) => results,
            Err(error) => {
                tracing::warn!(outbox_count = items.len(), %error, "Failed to pre-format outbox messages");
                formatted
                    .failures
                    .extend(items.iter().map(|outbox| outbox.id));
                return formatted;
            }
        };
        for (outbox, result) in items.iter().zip(results) {
            match result {
                Ok(message) => {
                    formatted.messages.insert(outbox.id, message);
                }
                Err(error) => {
                    tracing::warn!(outbox_id = outbox.id, %error, "Failed to pre-format outbox message");
                    formatted.failures.insert(outbox.id);
                }
            }
        }
        formatted
    }

    async fn dispatch_rows(&self, rows: Vec<Delivery>, outboxes: HashMap<i64, Outbox>) -> Tally {
        let formatted = Arc::new(self.preformat(&rows, &outboxes).await);
        let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
        let frozen = match self.inner.store.load_frozen_requests(&ids).await {
            Ok(frozen) => frozen,
            Err(error) => {
                tracing::error!(%error, "Failed to load persisted delivery requests");
                return Tally::default();
            }
        };
        let (mut groups, remaining) = frozen_groups(&rows, &outboxes, frozen);
        let (unfrozen, orphans) = group_rows(remaining, &outboxes);
        groups.extend(unfrozen);
        let mut tally = Tally::default();
        for orphan in orphans {
            tally.fail(orphan.outbox_id);
        }
        tally.merge(self.dispatch_groups(groups, &formatted).await);
        tally
    }

    async fn dispatch_groups(&self, groups: Vec<Group>, formatted: &Arc<Formatted>) -> Tally {
        let slots = Arc::new(Semaphore::new(self.inner.config.delivery_parallelism));
        let mut tasks = JoinSet::new();
        for group in groups {
            let mut task = Task {
                engine: self.clone(),
                formatted: Arc::clone(formatted),
                meta: group.meta.clone(),
                tally: Tally::default(),
            };
            let slots = Arc::clone(&slots);
            tasks.spawn(async move {
                let _slot = slots.acquire_owned().await;
                task.group(group.frozen, group.claimed).await;
                task.tally
            });
        }
        let mut tally = Tally::default();
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok(done) => tally.merge(done),
                Err(error) => tracing::warn!(%error, "Delivery dispatch worker failed"),
            }
        }
        tally
    }
}

struct Task<K, L> {
    engine: Engine<K, L>,
    formatted: Arc<Formatted>,
    meta: Meta,
    tally: Tally,
}

impl<K: Kv, L: RoomLister + 'static> Task<K, L> {
    async fn group(&mut self, frozen: Option<FrozenRequest>, claimed: Claimed) {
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
        match inner
            .formatter
            .grouped(self.meta.kind, &items, &inner.metrics)
            .await
        {
            Ok(message) => self.grouped(members, message).await,
            Err(error) => {
                if self
                    .prepared_failure(&members, (RETRY_NOW, REASON_FORMAT))
                    .await
                {
                    tracing::warn!(room_id = %identifier_token(&self.meta.room_id), channel_id = %self.meta.channel_id, kind = self.meta.kind.label(), count = members.len(), %error, "Failed to format grouped delivery");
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
            tracing::error!(%error, "Invalid persisted provider request");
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
                tracing::warn!(room_id = %identifier_token(&self.meta.room_id), channel_id = %self.meta.channel_id, kind = self.meta.kind.label(), count = claimed.len(), error, "Failed to build grouped delivery request");
            }
        }
        self.record_failure(claimed, mode, "dedupe key");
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
                tracing::error!(%error, "Failed to freeze delivery request; preserving preparation");
                return None;
            }
        };
        if let Err(error) = frozen.client_request_id() {
            tracing::error!(%error, "Invalid frozen delivery request");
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
        let count = claimed.len();
        let operation = match applied {
            Ok(applied) => self
                .confirmed("begin_sending", Ok(applied.result), count)
                .then_some(applied.value),
            Err(error) => {
                self.confirmed("begin_sending", Err(error), count);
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
        count: usize,
    ) -> bool {
        self.engine
            .inner
            .metrics
            .lifecycle(operation, outcome.as_ref(), count);
        match outcome {
            Ok(result) if result.outcome == ApplyOutcome::Applied => {
                self.tally.touched.extend(result.touched_outbox_ids);
                true
            }
            Ok(result) => {
                tracing::error!(
                    operation,
                    outcome = result.outcome.label(),
                    delivery_count = count,
                    "YouTube delivery lifecycle transition was not confirmed"
                );
                false
            }
            Err(error) => {
                tracing::error!(operation, outcome = error.result.outcome.label(), delivery_count = count, %error, "YouTube delivery lifecycle transition was not confirmed");
                false
            }
        }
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
        self.confirmed("prepared_failure", applied, claimed.len())
    }

    async fn started_failure(
        &mut self,
        operation: &StartedOperation,
        cause: (Failure, &'static str),
    ) -> bool {
        let (failure, reason) = cause;
        let applied = self
            .engine
            .inner
            .store
            .apply_started_failure(operation, FailureCause { failure, reason })
            .await;
        self.confirmed("provider_failure", applied, operation.owner_ids().len())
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
        tokio::time::timeout(
            timeout,
            inner
                .sender
                .send(&request.room_id, &prepared, &client_request_id),
        )
        .await
        .map_err(|_| SendFailure::TimedOut(timeout))?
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
            Err(store) => Err(SendFailure::Unsaved { send: error, store }),
        }
    }

    async fn complete(&mut self, started: &Started, iris_request_id: String, mode: Mode) {
        let inner = &self.engine.inner;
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
        let owners = started.operation.owner_ids().len();
        let outcome = applied
            .as_ref()
            .map_or_else(|error| error.result.outcome, |result| result.outcome);
        if !self.confirmed("complete_sent", applied, owners) {
            return;
        }
        self.engine
            .inner
            .metrics
            .ledger("record_sent", outcome, owners);
        self.record_success(&started.claimed, mode);
    }

    fn record_success(&mut self, claimed: &Claimed, mode: Mode) {
        let room_id = identifier_token(&self.meta.room_id);
        match mode {
            Mode::PerRoom => tracing::debug!(
                delivery_id = claimed.rows[0].id,
                outbox_id = claimed.rows[0].outbox_id,
                room_id,
                "Sent per-room delivery"
            ),
            Mode::Grouped => {
                tracing::info!(room_id, channel_id = %self.meta.channel_id, kind = self.meta.kind.label(), count = claimed.len(), "Sent grouped delivery");
            }
        }
        audit::result(claimed, mode, Sent::Success);
        for row in &claimed.rows {
            self.tally.sent.push(row.id);
            self.tally.touched.push(row.outbox_id);
        }
    }

    fn record_failure(&mut self, claimed: &Claimed, mode: Mode, reason: &str) {
        audit::result(claimed, mode, Sent::Failure(reason));
        for row in &claimed.rows {
            self.tally.fail(row.outbox_id);
        }
    }

    fn record_send_failure(&mut self, started: &Started, mode: Mode, failure: &SendFailure) {
        let room_id = identifier_token(&self.meta.room_id);
        let dedupe_keys = started.request.dedupe_keys.len();
        match mode {
            Mode::PerRoom => {
                tracing::warn!(delivery_id = started.claimed.rows[0].id, outbox_id = started.claimed.rows[0].outbox_id, room_id, dedupe_key.count = dedupe_keys, error = %failure, "Failed to send per-room delivery");
            }
            Mode::Grouped => {
                tracing::warn!(room_id, channel_id = %self.meta.channel_id, kind = self.meta.kind.label(), count = started.claimed.len(), dedupe_key.count = dedupe_keys, error = %failure, "Failed to send grouped delivery");
            }
        }
        self.record_failure(&started.claimed, mode, failure.audit_reason());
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

    async fn send_failure(&mut self, started: &Started, failure: SendFailure, mode: Mode) {
        let Some(cause) = self.failure_cause(started, &failure, mode) else {
            return;
        };
        if mode == Mode::Grouped && matches!(cause.0, Failure::Permanent) && failure.falls_back() {
            self.log_fallback(started, &failure);
            self.fallback(started).await;
            return;
        }
        self.fail_started(started, cause, (mode, &failure)).await;
    }

    async fn per_room_failure(&mut self, started: &Started, failure: SendFailure) {
        if let Some(cause) = self.failure_cause(started, &failure, Mode::PerRoom) {
            self.fail_started(started, cause, (Mode::PerRoom, &failure))
                .await;
        }
    }

    async fn fail_started(
        &mut self,
        started: &Started,
        cause: (Failure, &'static str),
        sent: (Mode, &SendFailure),
    ) {
        if self.started_failure(&started.operation, cause).await {
            self.record_send_failure(started, sent.0, sent.1);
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
                tracing::warn!(room_id = %identifier_token(&self.meta.room_id), channel_id = %self.meta.channel_id, kind = self.meta.kind.label(), count = started.claimed.len(), dedupe_key.count = dedupe_keys, error = %failure, "Grouped delivery send outcome unknown, holding rows for stale sending quarantine");
            }
        }
    }

    fn log_fallback(&self, started: &Started, failure: &SendFailure) {
        tracing::warn!(room_id = %identifier_token(&self.meta.room_id), channel_id = %self.meta.channel_id, kind = self.meta.kind.label(), count = started.claimed.len(), dedupe_key.count = started.request.dedupe_keys.len(), error = %failure, "Grouped delivery send failed, falling back to version-fenced individual deliveries");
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
                tracing::warn!(error, "Failed to prepare grouped fallback");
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
                tracing::error!(%error, "Failed to freeze grouped fallback");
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
                (started.operation.for_owner(id), by_owner.remove(&id))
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
