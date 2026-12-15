mod card;
mod flight;
mod key;
mod prewarm;

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use hololive_render::schedulecard::{self, Format, Template};
use hololive_shared::member::Member;
use hololive_shared::valkey::Valkey;
use tokio::time::Instant;

use super::cache::{CacheStats, ImageCache, Limits};
use super::draw::{Drawing, Priority, RenderExecutor, ScheduleDraw};
use super::generation::Generations;
use super::metrics::{CacheName, Metrics};
use super::photos::Photos;
use super::record::is_card_image;
use super::shared::SharedCache;
use super::variant::{IndexFn, VariantPicker, random_index};
use crate::scheduleposter::PublishedSchedule;

pub(super) use card::{CardInput, card};
use flight::Flights;
pub(super) use key::{Design, ScheduleKey, highlight_key};

pub const FORMAT: Format = Format::Portrait3x4;
pub const CACHE_LIMITS: (usize, usize) = (128, 64 << 20);
pub const CACHE_TTL: Duration = Duration::from_hours(7 * 24);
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
    pub template: Template,
    pub deadline: Option<Instant>,
    pub variant_seed: Option<u64>,
}

pub(super) struct Inner {
    format: Format,
    cache: ImageCache<ScheduleKey>,
    generations: Generations<String>,
    flights: Flights,
    shared: SharedCache,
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
            Drawing::new(
                Arc::new(
                    schedulecard::Renderer::new()?.with_page_dispatch(executor.page_dispatch()),
                ),
                executor,
            ),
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
        Self {
            inner: Arc::new(Inner {
                format: FORMAT,
                cache: ImageCache::new(CacheName::Schedule, limits, Arc::clone(&metrics)),
                generations: Generations::new(),
                flights: Flights::new(),
                shared: SharedCache::new(config.store, CACHE_TTL, "schedule_card_cache_failed"),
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

    pub async fn render(&self, request: ScheduleRequest<'_>) -> Result<Vec<Bytes>, ScheduleError> {
        self.inner
            .render(request, Vec::new(), Priority::Request)
            .await
    }

    pub(in crate::bot) async fn render_notice(
        &self,
        request: ScheduleRequest<'_>,
        post_ids: &[i64],
    ) -> Result<Vec<Bytes>, ScheduleError> {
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
    ) -> Result<Vec<Bytes>, ScheduleError> {
        if post_ids.is_empty() || post_ids.iter().any(|id| *id <= 0) {
            return Err(ScheduleError::InvalidHighlight(post_ids.to_vec()));
        }
        let mut sorted = post_ids.to_vec();
        sorted.sort_unstable();
        self.inner.render(request, sorted, Priority::Notice).await
    }
}

impl Inner {
    async fn render(
        self: &Arc<Self>,
        request: ScheduleRequest<'_>,
        highlight: Vec<i64>,
        priority: Priority,
    ) -> Result<Vec<Bytes>, ScheduleError> {
        let member = request.member;
        let pool = schedulecard::variants(&member.channel_id, self.format, request.template);
        let variant = match request.variant_seed {
            Some(seed) if !pool.is_empty() => {
                let len = u64::try_from(pool.len()).unwrap_or(1);
                let index = usize::try_from(seed % len).unwrap_or(0);
                pool[index]
            }
            _ => self
                .variants
                .pick(&member.channel_id, &pool)
                .unwrap_or_default(),
        };
        let mut key = ScheduleKey::new(
            member,
            request.schedule,
            &Design {
                format: self.format,
                template: request.template,
                variant,
            },
        );
        key.highlight = highlight_key(&highlight);
        let job = flight::Job {
            key,
            member: member.clone(),
            schedule: request.schedule.clone(),
            highlight,
            prefetched: None,
            priority,
        };
        let (pages, _) = self.flight(job, request.deadline).await?;
        Ok(pages)
    }
}

pub(super) fn validate_album(pages: &[Bytes]) -> Result<(), ScheduleError> {
    if pages.is_empty() || pages.iter().any(|p| !is_card_image(p)) {
        return Err(ScheduleError::MissingPage);
    }
    if pages.len() > schedulecard::MAX_PAGES {
        return Err(ScheduleError::Budget);
    }
    let mut remaining = schedulecard::MAX_ALBUM_BYTES;
    for page in pages {
        if page.len() > remaining.min(schedulecard::MAX_PAGE_BYTES) {
            return Err(ScheduleError::Budget);
        }
        remaining -= page.len();
    }
    Ok(())
}
