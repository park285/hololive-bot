mod flight;
mod key;
mod prewarm;

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use cache::flight::FlightOptions;
use hololive_model::contracts::alarm::CelebrationKind;
use hololive_render_calendar::{PageKind, Theme};
use hololive_store::member::CalendarEntry;
use hololive_store::messagestrings::{self, MessageStrings};
use hololive_valkey::Valkey;
use time::Month;
use tokio::time::Instant;

use super::cache::{ImageCache, Limits};
use super::draw::{CalendarDraw, Drawing, RenderExecutor};
use super::generation::Generations;
use super::metrics::{CacheName, Metrics, Outcome, Path};
use super::photos::{CachePolicy, Fetched, MAX_FETCHES, Photos};
use super::shared::SharedCache;
use super::variant::{IndexFn, VariantPicker, random_index};

use flight::Flights;
pub use key::CalendarMonth;
pub(super) use key::{CalendarKey, unique_photo_urls};
#[cfg(test)]
pub(super) use key::{RENDER_REVISION, hash_entries};

pub const CACHE_LIMITS: (usize, usize) = (64, 96 << 20);
pub const CACHE_TTL: Duration = Duration::from_hours(3 * 24);

#[derive(Clone, Debug, thiserror::Error)]
pub enum CalendarError {
    #[error("calendar album render request: month {0}")]
    InvalidMonth(u8),
    #[error("render calendar album")]
    Draw(#[source] Arc<hololive_render_calendar::RenderError>),
    #[error("render calendar album: panicked")]
    Panicked,
    #[error("await calendar render: abandoned")]
    Abandoned,
}

pub struct CalendarConfig {
    pub store: Option<Valkey>,
    pub strings: Option<Arc<MessageStrings>>,
    pub photos: Photos,
    pub metrics: Arc<Metrics>,
}

pub(super) struct Inner {
    cache: ImageCache<CalendarKey>,
    generations: Generations<CalendarMonth>,
    flights: Flights,
    shared: SharedCache,
    variants: VariantPicker<Theme>,
    strings: Option<Arc<MessageStrings>>,
    photos: Photos,
    draw: Drawing<dyn CalendarDraw>,
    metrics: Arc<Metrics>,
}

pub struct Calendar {
    inner: Arc<Inner>,
}

impl Clone for Calendar {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Plan {
    kind: PageKind,
    theme: Theme,
    entries: Arc<[CalendarEntry]>,
    global_truncated: bool,
    prefetched: Option<Arc<Fetched>>,
    skip_shared_read: bool,
    path: Path,
}

pub(super) struct Rendered {
    image: Bytes,
    policy: CachePolicy,
}

impl Calendar {
    pub fn new(config: CalendarConfig) -> Result<Self, hololive_render_calendar::FontError> {
        Self::with_executor(config, RenderExecutor::for_host())
    }

    pub fn with_executor(
        config: CalendarConfig,
        executor: RenderExecutor,
    ) -> Result<Self, hololive_render_calendar::FontError> {
        Ok(Self::with_fonts_and_executor(
            config,
            Arc::new(hololive_render_calendar::FontSet::load()?),
            executor,
        ))
    }

    pub fn with_fonts_and_executor(
        config: CalendarConfig,
        fonts: Arc<hololive_render_calendar::FontSet>,
        executor: RenderExecutor,
    ) -> Self {
        Self::with_draw(
            config,
            Drawing::new(
                Arc::new(hololive_render_calendar::Renderer::with_fonts(fonts)),
                executor,
            ),
            random_index,
        )
    }

    pub(super) fn with_draw(
        config: CalendarConfig,
        draw: Drawing<dyn CalendarDraw>,
        index: IndexFn,
    ) -> Self {
        let (entries, bytes) = CACHE_LIMITS;
        let metrics = config.metrics;
        Self {
            inner: Arc::new(Inner {
                cache: ImageCache::new(
                    CacheName::Calendar,
                    Limits { entries, bytes },
                    Arc::clone(&metrics),
                ),
                generations: Generations::new(),
                flights: Flights::new(FlightOptions::abort_when_abandoned()),
                shared: SharedCache::new(config.store, CACHE_TTL, "calendar_image_cache_failed"),
                variants: VariantPicker::new(index),
                strings: config.strings,
                photos: config.photos,
                draw,
                metrics,
            }),
        }
    }

    pub fn advance_all_generations(&self) -> u64 {
        self.inner.generations.advance_all()
    }

    #[cfg(test)]
    pub(super) fn cache_size(&self) -> (usize, usize) {
        self.inner.cache.size()
    }

    pub async fn render(
        &self,
        month: CalendarMonth,
        entries: &[CalendarEntry],
    ) -> Result<Vec<Bytes>, CalendarError> {
        let scope = valid(month)?;
        let plans = plan_pages(entries, |kind| {
            let label = format!("{:04}-{:02}:{}", month.year, month.month, kind.as_str());
            self.inner
                .variants
                .pick(&label, &Theme::POOL)
                .unwrap_or(Theme::PrismDaylight)
        });
        self.inner.render_plans(scope, plans).await
    }

    pub async fn render_with_theme(
        &self,
        month: CalendarMonth,
        theme: Theme,
        entries: &[CalendarEntry],
    ) -> Result<Vec<Bytes>, CalendarError> {
        let scope = valid(month)?;
        self.inner
            .render_plans(scope, plan_pages(entries, |_| theme))
            .await
    }
}

fn valid(month: CalendarMonth) -> Result<CalendarMonth, CalendarError> {
    Month::try_from(month.month).map_err(|_| CalendarError::InvalidMonth(month.month))?;
    Ok(month)
}

pub(super) fn plan_pages(
    entries: &[CalendarEntry],
    mut theme: impl FnMut(PageKind) -> Theme,
) -> Vec<Plan> {
    let global_truncated = unique_photo_urls(entries, MAX_FETCHES).1;
    let plan = |kind, theme, entries: Vec<CalendarEntry>| Plan {
        kind,
        theme,
        entries: entries.into(),
        global_truncated,
        prefetched: None,
        skip_shared_read: false,
        path: Path::Request,
    };
    if entries.is_empty() {
        return vec![plan(PageKind::Empty, theme(PageKind::Empty), Vec::new())];
    }
    let (birthdays, anniversaries): (Vec<_>, Vec<_>) = entries
        .iter()
        .cloned()
        .partition(|e| e.kind == CelebrationKind::Birthday);
    let mut plans = Vec::with_capacity(2);
    for (kind, group) in [
        (PageKind::Birthday, birthdays),
        (PageKind::Anniversary, anniversaries),
    ] {
        if !group.is_empty() {
            plans.push(plan(kind, theme(kind), group));
        }
    }
    plans
}

impl Inner {
    async fn render_plans(
        self: &Arc<Self>,
        scope: CalendarMonth,
        plans: Vec<Plan>,
    ) -> Result<Vec<Bytes>, CalendarError> {
        let mut out = Vec::with_capacity(plans.len());
        for plan in plans {
            let started = Instant::now();
            let key = CalendarKey::new(scope, plan.kind, plan.theme, &plan.entries);
            if let Some(first) = self.cache.get(&key, Path::Request) {
                self.record(Path::Request, Outcome::Hit, started);
                out.push(first);
                continue;
            }
            let (outcome, _) = self.coalesced(key, plan, started).await?;
            out.push(outcome.image);
        }
        Ok(out)
    }

    fn record(&self, path: Path, outcome: Outcome, started: Instant) {
        self.metrics
            .duration((CacheName::Calendar, path, outcome), started.elapsed());
    }

    pub(super) fn page(
        &self,
        scope: CalendarMonth,
        plan: &Plan,
        fetched: &Fetched,
    ) -> hololive_render_calendar::Page {
        let text = |key| {
            self.strings
                .as_ref()
                .map_or_else(String::new, |s| s.text(key).to_owned())
        };
        hololive_render_calendar::Page {
            year: scope.year,
            month: Month::try_from(scope.month).unwrap_or(Month::January),
            kind: plan.kind,
            theme: plan.theme,
            entries: plan
                .entries
                .iter()
                .map(|e| page_entry(e, fetched))
                .collect(),
            empty_text: text(messagestrings::CALENDAR_EMPTY),
            unknown_name: text(messagestrings::CALENDAR_UNKNOWN),
        }
    }
}

fn page_entry(entry: &CalendarEntry, fetched: &Fetched) -> hololive_render_calendar::Entry {
    let member = &entry.member;
    hololive_render_calendar::Entry {
        day: entry.day,
        kind: match entry.kind {
            CelebrationKind::Birthday => hololive_render_calendar::Kind::Birthday,
            CelebrationKind::Anniversary => hololive_render_calendar::Kind::Anniversary,
        },
        ordinal: entry.ordinal,
        member: Some(hololive_render_calendar::Member {
            short_korean_name: member.short_korean_name.clone(),
            name_ko: member.name_ko.clone(),
            name: member.name.clone(),
            unit: member.units.first().cloned(),
            photo: fetched.photos.get(&member.photo).cloned(),
        }),
    }
}
