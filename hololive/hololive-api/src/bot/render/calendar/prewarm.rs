use std::sync::Arc;

use hololive_render::calendar::{PageKind, Theme};
use hololive_shared::member::CalendarEntry;
use tokio::time::Instant;

use super::{Calendar, CalendarError, CalendarKey, CalendarMonth, Inner, Plan, plan_pages, valid};
use crate::bot::render::PrewarmError;
use crate::bot::render::draw::{Demand, Priority};
use crate::bot::render::metrics::{CacheName, Lookup, Path, Tier};
use crate::bot::render::shared::Kept;

struct Missing {
    key: CalendarKey,
    plan: Plan,
}

impl Calendar {
    pub async fn prewarm(
        &self,
        month: CalendarMonth,
        entries: &[CalendarEntry],
    ) -> Result<usize, PrewarmError<CalendarError>> {
        let scope = valid(month).map_err(|source| PrewarmError { warmed: 0, source })?;
        let groups = self.inner.collect_missing(scope, entries).await;
        let mut warmed = 0;
        for items in groups {
            warmed += self
                .inner
                .prewarm_kind(items)
                .await
                .map_err(|e| PrewarmError {
                    warmed: warmed + e.warmed,
                    source: e.source,
                })?;
        }
        Ok(warmed)
    }
}

impl Inner {
    async fn collect_missing(
        self: &Arc<Self>,
        scope: CalendarMonth,
        entries: &[CalendarEntry],
    ) -> Vec<Vec<Missing>> {
        let mut order: Vec<PageKind> = Vec::new();
        let mut missing: Vec<Missing> = Vec::new();
        let plans = Theme::POOL
            .into_iter()
            .flat_map(|theme| plan_pages(entries, |_| theme));
        for plan in plans {
            let key = CalendarKey::new(scope, plan.kind, plan.theme, &plan.entries);
            if self.is_warm(&key).await {
                continue;
            }
            if !order.contains(&plan.kind) {
                order.push(plan.kind);
            }
            missing.push(Missing { key, plan });
        }
        order
            .into_iter()
            .map(|kind| missing.extract_if(.., |m| m.plan.kind == kind).collect())
            .collect()
    }

    async fn is_warm(&self, key: &CalendarKey) -> bool {
        let shared_key = key.album_key();
        let hash = key.record_hash();
        if self.cache.has(key, Path::Prewarm) {
            let kept = Kept {
                key,
                scope: &key.scope,
                shared_key: &shared_key,
                hash: &hash,
                content_version: 0,
            };
            return self.shared.keep(&self.cache, &self.generations, kept).await;
        }
        if !self.shared.enabled() {
            return false;
        }
        let held = self.shared.holds(&shared_key, &hash).await;
        let result = if held { Lookup::Hit } else { Lookup::Miss };
        self.metrics
            .lookup((CacheName::Calendar, Tier::Shared, Path::Prewarm, result));
        held
    }

    async fn prewarm_kind(
        self: &Arc<Self>,
        items: Vec<Missing>,
    ) -> Result<usize, PrewarmError<CalendarError>> {
        let Some(first) = items.first() else {
            return Ok(0);
        };
        if first.plan.global_truncated {
            return Ok(0);
        }
        let (urls, truncated) = super::unique_photo_urls(&first.plan.entries, super::MAX_FETCHES);
        let loader = self.photos.on(
            &self.draw.executor,
            &Demand::new(Priority::Prewarm),
            &self.metrics,
        );
        let fetched = Arc::new(loader.fetch(&urls, truncated).await);
        if !fetched.policy.disk || !fetched.policy.memory {
            return Ok(0);
        }
        let mut warmed = 0;
        for Missing { key, mut plan } in items {
            if self.cache.has_durable(&key) {
                continue;
            }
            plan.prefetched = Some(Arc::clone(&fetched));
            plan.skip_shared_read = true;
            plan.path = Path::Prewarm;
            let (done, shared) = self
                .coalesced(key, plan, Instant::now())
                .await
                .map_err(|source| PrewarmError { warmed, source })?;
            if done.stored && !shared {
                warmed += 1;
            }
        }
        Ok(warmed)
    }
}
