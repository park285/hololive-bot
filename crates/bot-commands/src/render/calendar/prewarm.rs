use std::sync::Arc;

use hololive_render_calendar::{PageKind, Theme};
use hololive_store::member::CalendarEntry;
use tokio::time::Instant;

use super::{Calendar, CalendarError, CalendarKey, CalendarMonth, Inner, Plan, plan_pages, valid};
use crate::render::PrewarmError;
use crate::render::draw::{Demand, Priority};
use crate::render::metrics::Path;
use crate::render::photos::CachePolicy;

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
        let groups = self.inner.collect_missing(scope, entries);
        let mut warmed = 0;
        let mut unfinished = None;
        for items in groups {
            let (stored, problem) =
                self.inner
                    .prewarm_kind(items)
                    .await
                    .map_err(|e| PrewarmError {
                        warmed: warmed + e.warmed,
                        source: e.source,
                    })?;
            warmed += stored;
            unfinished = unfinished.or(problem);
        }
        unfinished.map_or(Ok(warmed), |source| Err(PrewarmError { warmed, source }))
    }
}

impl Inner {
    fn collect_missing(
        &self,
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
            if self.cache.is_warm(&key) {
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

    async fn prewarm_kind(
        self: &Arc<Self>,
        items: Vec<Missing>,
    ) -> Result<(usize, Option<CalendarError>), PrewarmError<CalendarError>> {
        let Some(first) = items.first() else {
            return Ok((0, None));
        };
        let (urls, truncated) = super::unique_photo_urls(&first.plan.entries, super::MAX_FETCHES);
        if truncated {
            return Ok((0, None));
        }
        let loader = self.photos.on(
            &self.draw.executor,
            &Demand::new(Priority::Prewarm),
            &self.metrics,
        );
        let fetched = Arc::new(loader.fetch(&urls, truncated).await);
        if fetched.policy == CachePolicy::Uncacheable {
            return Ok((0, Some(CalendarError::MissingPhoto)));
        }
        let missing_photos = fetched.missing_photos();
        let mut problem = (missing_photos > 0).then_some(CalendarError::MissingPhoto);
        let mut warmed = 0;
        for Missing { key, mut plan } in items {
            plan.prefetched = Some(Arc::clone(&fetched));
            plan.path = Path::Prewarm;
            let (done, shared) = self
                .coalesced(key.clone(), plan, Instant::now())
                .await
                .map_err(|source| PrewarmError { warmed, source })?;
            if done.stored && !shared {
                warmed += 1;
            }
            let kept = self.cache.image_missing_at_most(&key, missing_photos);
            if kept.is_none() {
                problem.get_or_insert(CalendarError::NotKept);
            }
        }
        Ok((warmed, problem))
    }
}
