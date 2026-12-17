mod card;
mod flight;
mod key;
mod prewarm;

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use hololive_render::schedulecard;
use hololive_shared::member::Member;
use hololive_shared::valkey::Valkey;

use super::cache::{CacheStats, ImageCache, Limits};
use super::draw::{Drawing, Priority, RenderExecutor, ScheduleDraw};
use super::generation::Generations;
use super::metrics::{CacheName, Metrics};
use super::photos::Photos;
use super::shared::SharedCache;
use super::variant::{IndexFn, VariantPicker, random_index};
use crate::bot::collectedschedule::CollectedSchedule;
use crate::scheduleposter::PublishedSchedule;

pub(super) use card::{CardInput, CollectedCardInput, card, collected_card};
use flight::{Flights, JobSchedule};
#[cfg(test)]
pub(super) use key::ConfirmedKey;
pub(super) use key::{ScheduleKey, highlight_key};

pub const CACHE_LIMITS: (usize, usize) = (128, 64 << 20);
pub const CACHE_TTL: Duration = Duration::from_hours(7 * 24);
pub const COLLECTED_CACHE_TTL: Duration = Duration::from_mins(10);
pub(super) const DRAW_BUDGET: Duration = Duration::from_secs(12);

#[derive(Clone, Debug, thiserror::Error)]
pub enum ScheduleError {
    #[error("invalid schedule card: highlight post ids must be positive, got {0:?}")]
    InvalidHighlight(Vec<i64>),
    #[error("schedule exceeds image budget")]
    Budget,
    #[error("render schedule card: deadline exceeded")]
    Timeout,
    #[error("draw schedule card")]
    Draw(#[source] Arc<schedulecard::RenderError>),
    #[error("draw schedule card: missing image page")]
    MissingPage,
    #[error("run shared schedule card render: panicked")]
    Panicked,
    #[error("wait for schedule card: abandoned")]
    Abandoned,
}

impl ScheduleError {
    pub const fn is_budget(&self) -> bool {
        matches!(self, Self::Budget)
    }
}

pub struct ScheduleConfig {
    pub store: Option<Valkey>,
    pub photos: Photos,
    pub metrics: Arc<Metrics>,
}

#[derive(Clone, Copy, Debug)]
pub struct ScheduleRequest<'a> {
    pub member: &'a Member,
    pub schedule: &'a PublishedSchedule,
    pub variant_seed: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
pub struct CollectedScheduleRequest<'a> {
    pub member: &'a Member,
    pub schedule: &'a CollectedSchedule,
    pub variant_seed: Option<u64>,
}

pub(super) struct Inner {
    cache: ImageCache<ScheduleKey>,
    generations: Generations<String>,
    flights: Flights,
    shared: SharedCache,
    collected_shared: SharedCache,
    collected_seq: AtomicI64,
    variants: VariantPicker<&'static str>,
    photos: Photos,
    draw: Drawing<dyn ScheduleDraw, String>,
    metrics: Arc<Metrics>,
}

#[derive(Clone)]
pub struct Schedule {
    inner: Arc<Inner>,
}

impl Schedule {
    pub fn new(config: ScheduleConfig) -> Result<Self, schedulecard::FontError> {
        Self::with_executor(config, RenderExecutor::for_host())
    }

    pub(in crate::bot) fn with_executor(
        config: ScheduleConfig,
        executor: RenderExecutor,
    ) -> Result<Self, schedulecard::FontError> {
        Ok(Self::with_draw(
            config,
            Drawing::new(Arc::new(schedulecard::Renderer::new()?), executor),
            random_index,
            Limits {
                entries: CACHE_LIMITS.0,
                bytes: CACHE_LIMITS.1,
            },
        ))
    }

    pub(super) fn with_draw(
        config: ScheduleConfig,
        draw: Drawing<dyn ScheduleDraw, String>,
        index: IndexFn,
        limits: Limits,
    ) -> Self {
        let metrics = config.metrics;
        let collected_store = config.store.clone();
        Self {
            inner: Arc::new(Inner {
                cache: ImageCache::new(CacheName::Schedule, limits, Arc::clone(&metrics)),
                generations: Generations::new(),
                flights: Flights::new(),
                shared: SharedCache::new(config.store, CACHE_TTL, "schedule_card_cache_failed"),
                collected_shared: SharedCache::new(
                    collected_store,
                    COLLECTED_CACHE_TTL,
                    "collected_schedule_card_cache_failed",
                ),
                collected_seq: AtomicI64::new(0),
                variants: VariantPicker::new(index),
                photos: config.photos,
                draw,
                metrics,
            }),
        }
    }

    pub fn advance_channel_generation(&self, channel_id: &str) -> u64 {
        if channel_id.is_empty() {
            return self.inner.generations.advance_all();
        }
        self.inner.generations.advance_scope(channel_id.to_owned())
    }

    pub fn advance_all_generations(&self) -> u64 {
        self.inner.generations.advance_all()
    }

    #[cfg(test)]
    pub(super) fn generation(&self, channel_id: &str) -> u64 {
        self.inner.generations.current(&channel_id.to_owned())
    }

    pub fn cache_stats(&self) -> CacheStats {
        self.inner.cache.stats()
    }

    pub async fn render(&self, request: ScheduleRequest<'_>) -> Result<Bytes, ScheduleError> {
        self.inner
            .render(request, Vec::new(), Priority::Request)
            .await
    }

    pub async fn render_collected(
        &self,
        request: CollectedScheduleRequest<'_>,
    ) -> Result<Bytes, ScheduleError> {
        self.inner.render_collected(request).await
    }

    pub(in crate::bot) async fn render_notice(
        &self,
        request: ScheduleRequest<'_>,
        post_ids: &[i64],
    ) -> Result<Bytes, ScheduleError> {
        if post_ids.is_empty() {
            self.inner
                .render(request, Vec::new(), Priority::Notice)
                .await
        } else {
            self.render_changes(request, post_ids).await
        }
    }

    pub async fn render_changes(
        &self,
        request: ScheduleRequest<'_>,
        post_ids: &[i64],
    ) -> Result<Bytes, ScheduleError> {
        if post_ids.is_empty() || post_ids.iter().any(|id| *id <= 0) {
            return Err(ScheduleError::InvalidHighlight(post_ids.to_vec()));
        }
        let mut sorted = post_ids.to_vec();
        sorted.sort_unstable();
        self.inner.render(request, sorted, Priority::Notice).await
    }
}

impl Inner {
    pub(super) const fn shared_cache(&self, key: &ScheduleKey) -> &SharedCache {
        if key.is_collected() {
            &self.collected_shared
        } else {
            &self.shared
        }
    }

    fn pick_variant(&self, channel_id: &str, variant_seed: Option<u64>) -> &'static str {
        let pool = schedulecard::variants(channel_id);
        match variant_seed {
            Some(seed) if !pool.is_empty() => {
                let len = u64::try_from(pool.len()).unwrap_or(1);
                let index = usize::try_from(seed % len).unwrap_or(0);
                pool[index]
            }
            _ => self.variants.pick(channel_id, &pool).unwrap_or_default(),
        }
    }

    async fn render(
        self: &Arc<Self>,
        request: ScheduleRequest<'_>,
        highlight: Vec<i64>,
        priority: Priority,
    ) -> Result<Bytes, ScheduleError> {
        let member = request.member;
        let variant = self.pick_variant(&member.channel_id, request.variant_seed);
        let key = ScheduleKey::new(member, request.schedule, variant)
            .with_highlight(highlight_key(&highlight));
        let commit_version = key.confirmed_content_version().unwrap_or(0);
        let job = flight::Job {
            key,
            member: member.clone(),
            schedule: JobSchedule::Confirmed(request.schedule.clone()),
            commit_version,
            highlight,
            prefetched: None,
            priority,
        };
        let (image, _) = self.flight(job).await?;
        Ok(image)
    }

    async fn render_collected(
        self: &Arc<Self>,
        request: CollectedScheduleRequest<'_>,
    ) -> Result<Bytes, ScheduleError> {
        let member = request.member;
        let variant = self.pick_variant(&member.channel_id, request.variant_seed);
        let key = ScheduleKey::collected(member, request.schedule, variant);
        let commit_version = self.collected_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let job = flight::Job {
            key,
            member: member.clone(),
            schedule: JobSchedule::Collected(request.schedule.clone()),
            commit_version,
            highlight: Vec::new(),
            prefetched: None,
            priority: Priority::Request,
        };
        let (image, _) = self.flight(job).await?;
        Ok(image)
    }
}
