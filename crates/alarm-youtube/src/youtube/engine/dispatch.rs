use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use hololive_model::contracts::youtube::OutboxKind;
use hololive_store::iris;
use hololive_store::kakaoroom::RoomLister;
use time::OffsetDateTime;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::audit::{self, Mode};
use super::classify::SendState;
use super::format::{Batch, Message};
use super::{Claimed, Engine};
use crate::kv::Kv;
use crate::youtube::lifecycle::Failure;
use crate::youtube::store::{
    Delivery, FrozenRequest, Outbox, Prepared as PreparedClaims, Route, StartedOperation,
    StoreError,
};

macro_rules! rows_event {
    ($level:ident, $meta:expr, $rows:expr; $($event:tt)+) => {{
        use $crate::youtube::engine::dispatch::{FollowerIds, OwnerIds};
        let rows = &$rows;
        tracing::$level!(
            delivery_ids = ?OwnerIds(rows),
            follower_delivery_ids = rows.operation.map(FollowerIds).map(tracing::field::debug),
            request_base_id = rows.request.map(|request| request.base_id.as_str()),
            generation = rows.request.map(|request| request.generation),
            room_id = identifier_token(&$meta.room_id),
            $($event)+
        );
    }};
}

mod task;

use task::Task;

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

struct Formatted {
    batch: Batch,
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

struct Rows<'a> {
    claimed: &'a Claimed,
    operation: Option<&'a StartedOperation>,
    request: Option<&'a FrozenRequest>,
}

struct OwnerIds<'a>(&'a Rows<'a>);

impl fmt::Debug for OwnerIds<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut ids = f.debug_list();
        if let Some(operation) = self.0.operation {
            ids.entries(operation.groups().iter().map(|group| group.owner.id));
        } else {
            ids.entries(self.0.claimed.rows.iter().map(|row| row.id));
        }
        ids.finish()
    }
}

struct FollowerIds<'a>(&'a StartedOperation);

impl fmt::Debug for FollowerIds<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let followers = self.0.groups().iter().flat_map(|group| &group.followers);
        f.debug_list().entries(followers.map(|row| row.id)).finish()
    }
}

struct Unit<'a> {
    rows: Rows<'a>,
    send_state: SendState,
}

impl<'a> Rows<'a> {
    const fn claimed(claimed: &'a Claimed, request: Option<&'a FrozenRequest>) -> Self {
        Self {
            claimed,
            operation: None,
            request,
        }
    }
}

impl Started {
    const fn rows(&self) -> Rows<'_> {
        Rows {
            claimed: &self.claimed,
            operation: Some(&self.operation),
            request: Some(&self.request),
        }
    }

    const fn unit(&self, send_state: SendState) -> Unit<'_> {
        Unit {
            rows: self.rows(),
            send_state,
        }
    }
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

    async fn preformat(&self, groups: &[Group]) -> Formatted {
        let mut seen = HashSet::new();
        let items: Vec<&Outbox> = groups
            .iter()
            .filter(|group| group.frozen.is_none() || group.claimed.len() > 1)
            .flat_map(|group| &group.claimed.outboxes)
            .filter(|outbox| seen.insert(outbox.id))
            .collect();
        let mut formatted = Formatted {
            batch: self.inner.formatter.batch(&items).await,
            messages: HashMap::with_capacity(items.len()),
            failures: HashSet::new(),
        };
        if items.is_empty() {
            return formatted;
        }
        let now = OffsetDateTime::now_utc();
        let results = match formatted
            .batch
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
        let formatted = Arc::new(self.preformat(&groups).await);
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
