use std::time::{Duration, SystemTime};

use hololive_alarm_core::kv::Kv;
use hololive_store::kakaoroom::RoomLister;
use workercontract::DiscardReason;

use super::Engine;
use crate::youtube::store::{ApplyOutcome, Blocked, CleanupCursor, QuarantineReport, ReviveCursor};

pub const CLEANUP_INTERVAL: Duration = Duration::from_hours(1);
const CLEANUP_BATCH: usize = 1000;
const BATCH_YIELD: Duration = Duration::from_millis(10);

fn log_blocked(blocked: &[Blocked], message: &'static str) {
    for entry in blocked {
        tracing::error!(
            logical_key_hash = %entry.key_hash,
            invariant_reason = entry.reason.label(),
            "{message}"
        );
    }
}

impl<K: Kv, L: RoomLister + 'static> Engine<K, L> {
    pub(super) async fn aggregate_once(&self) {
        self.quarantine_stale().await;
        self.release_unsendable_requests().await;
        self.reconcile_pending().await;
    }

    pub(super) async fn quarantine_stale(&self) {
        let inner = &self.inner;
        let report = inner.store.quarantine_stale(inner.config.batch_size).await;
        let report = match report {
            Ok(report) => report,
            Err(error) => {
                inner
                    .metrics
                    .lifecycle("quarantine_logical_group", Err(&error), 1);
                tracing::warn!(%error, "Failed to quarantine stale logical delivery groups");
                return;
            }
        };
        let count = report.quarantined.max(1);
        inner
            .metrics
            .lifecycle("quarantine_logical_group", Ok(&report.result), count);
        log_blocked(
            &report.blocked,
            "Blocked stale logical delivery group quarantine",
        );
        if report.result.outcome == ApplyOutcome::Applied && report.quarantined > 0 {
            self.settle_quarantine(&report).await;
        }
    }

    async fn settle_quarantine(&self, report: &QuarantineReport) {
        let inner = &self.inner;
        inner.metrics.ledger(
            "record_quarantined",
            report.result.outcome,
            report.quarantined,
        );
        let touched = &report.result.touched_outbox_ids;
        if let Err(error) = self.project(touched).await {
            tracing::warn!(%error, "Failed to update outbox statuses after logical group quarantine");
            return;
        }
        if let Err(error) = self.log_finalized(touched).await {
            tracing::warn!(%error, "Failed to log finalized community/shorts outbox results after logical group quarantine");
        }
        tracing::warn!(
            delivery_count = report.quarantined,
            outbox_count = touched.len(),
            older_than = ?inner.config.lock_timeout,
            "Quarantined stale logical delivery groups"
        );
    }

    pub(super) async fn reconcile_pending(&self) {
        let inner = &self.inner;
        let Ok(ids) = inner
            .store
            .pending_aggregate_outbox_ids(inner.config.batch_size)
            .await
            .inspect_err(|error| tracing::warn!(%error, "Failed to reconcile pending outbox aggregate statuses"))
        else {
            return;
        };
        if let Err(error) = self.project(&ids).await {
            tracing::warn!(%error, "Failed to reconcile pending outbox aggregate statuses");
            return;
        }
        if ids.is_empty() {
            return;
        }
        if let Err(error) = self.log_finalized(&ids).await {
            tracing::warn!(%error, "Failed to log finalized community/shorts outbox results");
            return;
        }
        tracing::info!(
            outbox_count = ids.len(),
            "Recovered outbox aggregate statuses from persisted delivery rows"
        );
    }

    pub(super) async fn cleanup(&self) {
        self.expire_pending().await;
        let cutoff = SystemTime::now()
            .checked_sub(self.inner.config.cleanup_after)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if !self.cleanup_terminal(cutoff).await {
            return;
        }
        self.cleanup_expired_fanout().await;
        if let Err(error) = self
            .inner
            .store
            .cleanup_orphan_requests(cutoff, CLEANUP_BATCH)
            .await
        {
            tracing::warn!(%error, "Failed to cleanup orphan requests");
        }
    }

    fn discard_stale(&self, count: usize) {
        let counters = &self.inner.instrumentation.counters;
        for _ in 0..count {
            counters.record_discard(DiscardReason::Stale);
        }
    }

    async fn release_unsendable_requests(&self) {
        let inner = &self.inner;
        match inner
            .store
            .release_unsendable_requests(inner.config.batch_size)
            .await
        {
            Ok(0) => {}
            Ok(released) => tracing::info!(
                released,
                "Released fresh deliveries from grouped requests that can no longer be sent"
            ),
            Err(error) => tracing::warn!(%error, "Failed to release unsendable grouped requests"),
        }
    }

    pub(super) async fn expire_pending(&self) {
        let inner = &self.inner;
        let mut cursor = 0;
        loop {
            let report = match inner
                .store
                .expire_pending(cursor, inner.config.batch_size)
                .await
            {
                Ok(report) => report,
                Err(error) => {
                    tracing::warn!(%error, "Failed to expire pending deliveries");
                    return;
                }
            };
            self.discard_stale(report.stale_expired);
            log_blocked(&report.blocked, "Blocked pending delivery expiry");
            if let Err(error) = self.project(&report.touched_outbox_ids).await {
                tracing::warn!(%error, "Failed to project expired pending deliveries");
                return;
            }
            if report.examined < inner.config.batch_size {
                return;
            }
            cursor = report.next_id;
            tokio::time::sleep(BATCH_YIELD).await;
        }
    }

    async fn cleanup_terminal(&self, cutoff: SystemTime) -> bool {
        let inner = &self.inner;
        let mut cursor = CleanupCursor::default();
        let (mut deleted, mut guarded) = (0, 0);
        loop {
            let report = match inner
                .store
                .cleanup_terminal_outboxes(cutoff, cursor, CLEANUP_BATCH)
                .await
            {
                Ok(report) => report,
                Err(error) => {
                    tracing::warn!(%error, "Failed to cleanup ledger-backed terminal outbox items");
                    return false;
                }
            };
            inner.metrics.cleanup(&report);
            deleted += report.deleted;
            guarded += report.guarded;
            if report.examined < CLEANUP_BATCH {
                break;
            }
            cursor = report.next;
            tokio::time::sleep(BATCH_YIELD).await;
        }
        if deleted > 0 || guarded > 0 {
            tracing::info!(
                deleted,
                guarded,
                "Completed ledger-backed terminal outbox cleanup scan"
            );
        }
        true
    }

    async fn cleanup_expired_fanout(&self) {
        let inner = &self.inner;
        let max_age = inner.config.cleanup_after.max(inner.config.claim_freshness);
        let mut total = 0;
        loop {
            let deleted = match inner
                .store
                .cleanup_expired_fanout(max_age, CLEANUP_BATCH)
                .await
            {
                Ok(deleted) => deleted.len(),
                Err(error) => {
                    tracing::warn!(%error, "Failed to cleanup expired fanout outbox items");
                    return;
                }
            };
            total += deleted;
            if deleted < CLEANUP_BATCH {
                break;
            }
            tokio::time::sleep(BATCH_YIELD).await;
        }
        if total > 0 {
            tracing::info!(deleted = total, "Cleaned up expired fanout outbox items");
        }
    }

    pub(super) async fn revive_once(&self, cursor: &mut ReviveCursor) {
        match self.revive(cursor).await {
            Ok(0) => {}
            Ok(revived) => tracing::info!(
                revived,
                freshness_window = ?self.inner.config.revive_freshness,
                "Revived stale failed outbox items for redelivery"
            ),
            Err(error) => tracing::warn!(error, "Failed to revive stale failed outbox items"),
        }
    }

    async fn revive(&self, cursor: &mut ReviveCursor) -> Result<usize, String> {
        let inner = &self.inner;
        let (freshness, batch) = (inner.config.revive_freshness, inner.config.batch_size);
        let report = inner
            .store
            .revive_failed_page(freshness, batch, cursor)
            .await
            .map_err(|error| {
                inner
                    .metrics
                    .lifecycle("revive_logical_group", Err(&error), 1);
                inner.metrics.revive_error();
                format!("revive failed lifecycle groups: {error}")
            })?;
        inner.metrics.lifecycle(
            "revive_logical_group",
            Ok(&report.result),
            report.revived_groups.max(1),
        );
        log_blocked(
            &report.blocked,
            "Blocked failed logical delivery group revive",
        );
        if report.result.outcome != ApplyOutcome::Applied {
            return Err(format!(
                "revive failed lifecycle groups: outcome {}",
                report.result.outcome.into_str()
            ));
        }
        let fanout = inner
            .store
            .revive_failed_fanout(freshness, batch)
            .await
            .map_err(|error| {
                inner.metrics.lifecycle_error("revive_fanout", 1);
                inner.metrics.revive_error();
                format!("revive failed fanout outboxes: {error}")
            })?;
        inner
            .metrics
            .lifecycle_applied("revive_fanout", fanout.len().max(1));
        let mut touched = report.result.touched_outbox_ids.clone();
        touched.extend(&fanout);
        if let Err(error) = self.project(&touched).await {
            tracing::warn!(%error, "Immediate aggregate projection failed after logical group revive");
        }
        let revived = report.revived_groups + fanout.len();
        inner.metrics.revived(revived);
        Ok(revived)
    }
}
