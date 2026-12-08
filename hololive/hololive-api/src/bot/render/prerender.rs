mod dirty;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_shared::member::{CalendarEntry, Member};
use time::{Date, OffsetDateTime};
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::calendar::{Calendar, CalendarMonth};
use super::metrics::{Metrics, Mode, PrerenderKind};
use super::schedule::Schedule;
use crate::scheduleposter::Card;

pub(super) use dirty::{Dirty, adjacent_months, jst_day};

pub const INTERVAL: Duration = Duration::from_mins(30);
pub const ITEM_TIMEOUT: Duration = Duration::from_mins(2);

pub trait Sources: Send + Sync + 'static {
    type Error: std::error::Error + Send + Sync + 'static;

    fn calendar_entries(
        &self,
        month: CalendarMonth,
    ) -> impl Future<Output = Result<Vec<CalendarEntry>, Self::Error>> + Send;

    fn members(&self) -> impl Future<Output = Result<Vec<Member>, Self::Error>> + Send;

    fn published_card(
        &self,
        member: &Member,
        day: Date,
    ) -> impl Future<Output = Result<Option<Card>, Self::Error>> + Send;
}

pub struct Prerenderer<Src> {
    sources: Src,
    calendar: Calendar,
    schedule: Schedule,
    metrics: Arc<Metrics>,
    dirty: Mutex<Dirty>,
    wake: Notify,
    interval: Duration,
    clock: fn() -> OffsetDateTime,
}

impl<Src: Sources> Prerenderer<Src> {
    pub fn new(
        sources: Src,
        calendar: Calendar,
        schedule: Schedule,
        metrics: Arc<Metrics>,
    ) -> Self {
        Self {
            sources,
            calendar,
            schedule,
            metrics,
            dirty: Mutex::new(Dirty {
                full_calendar: true,
                full_schedule: true,
                ..Dirty::default()
            }),
            wake: Notify::new(),
            interval: INTERVAL,
            clock: OffsetDateTime::now_utc,
        }
    }

    #[cfg(test)]
    pub(super) const fn with_clock(mut self, clock: fn() -> OffsetDateTime) -> Self {
        self.clock = clock;
        self
    }

    fn update(&self, f: impl FnOnce(&mut Dirty)) {
        f(&mut self.dirty.lock().unwrap_or_else(PoisonError::into_inner));
    }

    pub fn trigger(&self) {
        self.mark_all_dirty();
    }

    pub fn mark_all_dirty(&self) {
        self.update(|d| {
            d.full_calendar = true;
            d.full_schedule = true;
        });
        self.calendar.advance_all_generations();
        self.schedule.advance_all_generations();
        self.wake.notify_one();
    }

    pub fn mark_calendar_month_dirty(&self, year: i32, month: i32) {
        match u8::try_from(month) {
            Ok(month @ 1..=12) if year > 0 => {
                let target = CalendarMonth { year, month };
                self.update(|d| {
                    d.calendar_months.insert(target);
                });
                self.calendar.advance_month_generation(target);
            }
            _ => {
                self.update(|d| d.full_calendar = true);
                self.calendar.advance_all_generations();
            }
        }
        self.wake.notify_one();
    }

    pub fn mark_schedule_channel_dirty(&self, channel_id: &str) {
        if channel_id.is_empty() {
            self.mark_all_schedule_dirty();
            return;
        }
        self.update(|d| {
            d.schedule_channels.insert(channel_id.to_owned());
        });
        self.schedule.advance_channel_generation(channel_id);
        self.wake.notify_one();
    }

    pub fn mark_schedule_member_dirty(&self, member_id: i32) {
        if member_id <= 0 {
            self.mark_all_schedule_dirty();
            return;
        }
        self.update(|d| {
            d.schedule_members.insert(member_id);
        });
        self.schedule.advance_all_generations();
        self.wake.notify_one();
    }

    pub fn mark_member_profile_dirty(&self, member_id: i32, channel_ids: &[String]) {
        let channels: Vec<String> = channel_ids
            .iter()
            .filter(|c| !c.is_empty())
            .cloned()
            .collect();
        if member_id <= 0 && channels.is_empty() {
            self.mark_all_dirty();
            return;
        }
        self.update(|d| {
            if member_id > 0 {
                d.profile_members.insert(member_id);
            }
            d.profile_channels.extend(channels.iter().cloned());
        });
        self.calendar.advance_all_generations();
        if member_id > 0 {
            self.schedule.advance_all_generations();
        } else {
            for channel in &channels {
                self.schedule.advance_channel_generation(channel);
            }
        }
        self.wake.notify_one();
    }

    fn mark_all_schedule_dirty(&self) {
        self.update(|d| d.full_schedule = true);
        self.schedule.advance_all_generations();
        self.wake.notify_one();
    }

    pub async fn run(&self, shutdown: &CancellationToken) {
        let mut ticker = tokio::time::interval_at(Instant::now() + self.interval, self.interval);
        loop {
            if shutdown
                .run_until_cancelled(self.run_once())
                .await
                .is_none()
            {
                return;
            }
            if shutdown
                .run_until_cancelled(self.idle(&mut ticker))
                .await
                .is_none()
            {
                return;
            }
        }
    }

    async fn idle(&self, ticker: &mut tokio::time::Interval) {
        tokio::select! {
            () = self.wake.notified() => {}
            _ = ticker.tick() => self.update(|d| {
                d.full_calendar = true;
                d.full_schedule = true;
            }),
        }
    }

    pub async fn run_once(&self) -> (usize, usize) {
        let mut batch =
            std::mem::take(&mut *self.dirty.lock().unwrap_or_else(PoisonError::into_inner));
        if batch.is_empty() {
            return (0, 0);
        }
        let started = Instant::now();
        let now = (self.clock)();
        let adjacent = adjacent_months(now);
        let selection = self.resolve_members(&batch, &adjacent).await;
        batch.full_calendar |= selection.fallback_full_calendar;
        let (targets, calendar_mode) = batch.calendar_targets(&adjacent, &selection.profile_months);
        let calendar_warmed = self.prerender_calendar(&targets, calendar_mode).await;
        let schedule_mode = if batch.full_schedule {
            Mode::Full
        } else {
            Mode::Dirty
        };
        let schedule_warmed = self
            .prerender_schedules(&selection.members, jst_day(now), schedule_mode)
            .await;
        if calendar_warmed > 0 || schedule_warmed > 0 {
            tracing::info!(
                calendar_warmed,
                schedule_warmed,
                calendar_mode = calendar_mode.as_str(),
                schedule_mode = schedule_mode.as_str(),
                duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                "Card prerender cycle completed"
            );
        }
        (calendar_warmed, schedule_warmed)
    }

    async fn resolve_members(&self, batch: &Dirty, adjacent: &[CalendarMonth]) -> dirty::Selection {
        let empty = |fallback| dirty::Selection {
            members: Vec::new(),
            profile_months: std::collections::BTreeSet::new(),
            fallback_full_calendar: fallback,
        };
        if !batch.needs_members() {
            return empty(false);
        }
        match self.sources.members().await {
            Ok(members) => batch.select(members, adjacent),
            Err(error) => {
                self.update(|d| d.merge_member_work(batch.clone()));
                tracing::warn!(error = %error, "Schedule prerender member load failed");
                empty(batch.has_profile())
            }
        }
    }

    async fn prerender_calendar(&self, targets: &[CalendarMonth], mode: Mode) -> usize {
        let mut warmed = 0;
        for target in targets {
            self.metrics.dirty_item(PrerenderKind::Calendar, mode);
            warmed += self.prerender_month(*target).await;
        }
        warmed
    }

    async fn prerender_month(&self, month: CalendarMonth) -> usize {
        let warmed = match tokio::time::timeout(ITEM_TIMEOUT, self.warm_month(month)).await {
            Ok(Ok(warmed)) => return warmed,
            Ok(Err(warmed)) => warmed,
            Err(_) => {
                tracing::warn!(
                    year = month.year,
                    month = month.month,
                    "Calendar prerender failed: item timeout"
                );
                0
            }
        };
        self.update(|d| {
            d.calendar_months.insert(month);
        });
        warmed
    }

    async fn warm_month(&self, month: CalendarMonth) -> Result<usize, usize> {
        let entries = match self.sources.calendar_entries(month).await {
            Ok(entries) => entries,
            Err(error) => {
                tracing::warn!(year = month.year, month = month.month, error = %error, "Calendar prerender query failed");
                return Err(0);
            }
        };
        self.calendar
            .prewarm(month, &entries)
            .await
            .map_err(|error| {
                tracing::warn!(
                    year = month.year,
                    month = month.month,
                    warmed = error.warmed,
                    error = %error.source,
                    "Calendar prerender failed"
                );
                error.warmed
            })
    }

    async fn prerender_schedules(&self, members: &[Member], day: Date, mode: Mode) -> usize {
        let mut warmed = 0;
        for member in members.iter().filter(|m| !m.is_graduated) {
            self.metrics.dirty_item(PrerenderKind::Schedule, mode);
            warmed += tokio::time::timeout(ITEM_TIMEOUT, self.prerender_member(member, day))
                .await
                .unwrap_or_else(|_| {
                    tracing::warn!(channel_id = %member.channel_id, "Schedule prerender failed: item timeout");
                    0
                });
        }
        warmed
    }

    async fn prerender_member(&self, member: &Member, day: Date) -> usize {
        let card = match self.sources.published_card(member, day).await {
            Ok(Some(card)) => card,
            Ok(None) => return 0,
            Err(error) => {
                tracing::warn!(channel_id = %member.channel_id, error = %error, "Schedule prerender load failed");
                return 0;
            }
        };
        match self
            .schedule
            .prewarm(member, &card.schedule, card.template)
            .await
        {
            Ok(warmed) => warmed,
            Err(error) => {
                tracing::warn!(channel_id = %member.channel_id, warmed = error.warmed, error = %error.source, "Schedule prerender failed");
                error.warmed
            }
        }
    }
}
