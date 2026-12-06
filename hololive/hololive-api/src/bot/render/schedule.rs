mod card;
mod flight;
mod key;
mod prewarm;

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use hololive_render::schedulecard::{self, Format, Template};
use hololive_shared::member::Member;
use hololive_shared::valkey::Valkey;
use tokio::time::Instant;

use super::cache::{CacheStats, ImageCache, Limits};
use super::draw::{ScheduleDraw, Serialized};
use super::generation::Generations;
use super::metrics::{CacheName, Metrics};
use super::photos::Photos;
use super::record::is_card_image;
use super::shared::SharedCache;
use super::variant::{IndexFn, VariantPicker, random_index};
use crate::scheduleposter::PublishedSchedule;

pub(super) use card::{CardInput, card};
pub(super) use flight::Flights;
#[cfg(test)]
pub(super) use key::go_quote;
pub(super) use key::{Design, ScheduleKey, highlight_key};

pub const FORMAT: Format = Format::Portrait3x4;
pub const CACHE_LIMITS: (usize, usize) = (128, 64 << 20);
pub const CACHE_TTL: Duration = Duration::from_hours(7 * 24);
pub(super) const DRAW_BUDGET: Duration = Duration::from_secs(12);

#[derive(Clone, Debug)]
pub enum ScheduleError {
    InvalidHighlight(Vec<i64>),
    Budget,
    Timeout,
    Draw(Arc<schedulecard::RenderError>),
    MissingPage,
    Panicked,
    Abandoned,
}

impl ScheduleError {
    pub const fn is_budget(&self) -> bool {
        matches!(self, Self::Budget)
    }
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHighlight(ids) => {
                write!(
                    f,
                    "invalid schedule card: highlight post ids must be positive, got {ids:?}"
                )
            }
            Self::Budget => f.write_str("schedule exceeds image budget"),
            Self::Timeout => f.write_str("render schedule card: deadline exceeded"),
            Self::Draw(_) => f.write_str("draw schedule card"),
            Self::MissingPage => f.write_str("draw schedule card: missing image page"),
            Self::Panicked => f.write_str("run shared schedule card render: panicked"),
            Self::Abandoned => f.write_str("wait for schedule card: abandoned"),
        }
    }
}

impl std::error::Error for ScheduleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Draw(e) => Some(e.as_ref()),
            _ => None,
        }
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
}

pub(super) struct Inner {
    format: Format,
    cache: ImageCache<ScheduleKey>,
    generations: Generations<String>,
    flights: Mutex<Flights>,
    shared: SharedCache,
    variants: VariantPicker<&'static str>,
    photos: Photos,
    draw: Arc<dyn ScheduleDraw>,
    serial: Serialized,
    metrics: Arc<Metrics>,
}

#[derive(Clone)]
pub struct Schedule {
    inner: Arc<Inner>,
}

impl Schedule {
    pub fn new(config: ScheduleConfig) -> Result<Self, schedulecard::FontError> {
        Ok(Self::with_draw(
            config,
            Arc::new(schedulecard::Renderer::new()?),
            random_index,
            Limits {
                entries: CACHE_LIMITS.0,
                bytes: CACHE_LIMITS.1,
            },
        ))
    }

    pub(super) fn with_draw(
        config: ScheduleConfig,
        draw: Arc<dyn ScheduleDraw>,
        index: IndexFn,
        limits: Limits,
    ) -> Self {
        let metrics = config.metrics;
        Self {
            inner: Arc::new(Inner {
                format: FORMAT,
                cache: ImageCache::new(CacheName::Schedule, limits, Arc::clone(&metrics)),
                generations: Generations::new(),
                flights: Mutex::new(Flights::default()),
                shared: SharedCache::new(config.store, CACHE_TTL, "schedule_card_cache_failed"),
                variants: VariantPicker::new(index),
                photos: config.photos,
                draw,
                serial: Serialized::new(schedulecard::MAX_CONCURRENT_RENDERS),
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
        self.inner.render(request, Vec::new()).await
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
        self.inner.render(request, sorted).await
    }
}

impl Inner {
    async fn render(
        self: &Arc<Self>,
        request: ScheduleRequest<'_>,
        highlight: Vec<i64>,
    ) -> Result<Vec<Bytes>, ScheduleError> {
        let member = request.member;
        let pool = schedulecard::variants(&member.channel_id, self.format, request.template);
        let variant = self
            .variants
            .pick(&member.channel_id, &pool)
            .unwrap_or_default();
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
            prewarm: false,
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
