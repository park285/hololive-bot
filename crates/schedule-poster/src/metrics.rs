use std::sync::atomic::{AtomicU64, Ordering};

use hololive_api_shared::scheduleposter::PostStatus;
use hololive_shared::metrics::{Families, Metric};
use time::OffsetDateTime;

use super::config::Target;
use super::source::Route;

#[cfg(test)]
mod tests;

const ROWS: Metric<'static> = Metric::counter(
    "hololive_schedule_poster_rows_total",
    "Schedule poster row extraction outcomes per poster.",
);
const POSTS: Metric<'static> = Metric::counter(
    "hololive_schedule_poster_posts_total",
    "Schedule poster change detection outcomes per post.",
);
const CHANGE_CYCLES: Metric<'static> = Metric::counter(
    "hololive_schedule_poster_change_cycles_total",
    "Schedule poster change detection cycles by result.",
);
const CHANGE_LAST_COMPLETED: Metric<'static> = Metric::gauge(
    "hololive_schedule_poster_change_last_completed_timestamp_seconds",
    "Unix time of the last completed schedule poster change detection cycle.",
);
const X_PAGES: Metric<'static> = Metric::counter(
    "hololive_schedule_poster_x_pages_total",
    "Schedule poster X timeline page fetches per target channel and list by result.",
);
const X_PAGE_EPISODES: Metric<'static> = Metric::counter(
    "hololive_schedule_poster_x_page_episodes_total",
    "Completed X timeline page fetches per target channel and list after retries, excluding waiters.",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowsResult {
    Succeeded,
    Failed,
    Stale,
    StoreError,
    Paused,
}

impl RowsResult {
    const ALL: [Self; 5] = [
        Self::Succeeded,
        Self::Failed,
        Self::Stale,
        Self::StoreError,
        Self::Paused,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Stale => "stale",
            Self::StoreError => "store_error",
            Self::Paused => "paused",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CycleResult {
    Completed,
    Paused,
    StoreError,
}

impl CycleResult {
    const ALL: [Self; 3] = [Self::Completed, Self::Paused, Self::StoreError];

    const fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Paused => "paused",
            Self::StoreError => "store_error",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionResult {
    Completed,
    MaxPages,
    CursorLoop,
    SourceError,
}

impl CollectionResult {
    const ALL: [Self; 4] = [
        Self::Completed,
        Self::MaxPages,
        Self::CursorLoop,
        Self::SourceError,
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::MaxPages => "max_pages",
            Self::CursorLoop => "cursor_loop",
            Self::SourceError => "source_error",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XPage {
    Succeeded,
    Failed,
    Cancelled,
}

impl XPage {
    const ALL: [Self; 3] = [Self::Succeeded, Self::Failed, Self::Cancelled];

    const fn label(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimelineTask {
    Collect,
    Changes,
    ChangesMedia,
    Recollect,
}

impl TimelineTask {
    const ALL: [Self; 4] = [
        Self::Collect,
        Self::Changes,
        Self::ChangesMedia,
        Self::Recollect,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Collect => "collect",
            Self::Changes => "changes",
            Self::ChangesMedia => "changes_media",
            Self::Recollect => "recollect",
        }
    }

    pub(crate) const fn route(self) -> Route {
        match self {
            Self::Collect | Self::ChangesMedia => Route::Media,
            Self::Changes | Self::Recollect => Route::Statuses,
        }
    }
}

#[derive(Clone, Copy)]
pub enum TimelineEvent {
    Joined,
    Cached,
    Slowdown,
    Throttled,
    Unchanged,
    Eligible,
    Retried,
    DeadlineSkipped,
    Recovered,
    Partial,
    Cancelled,
}

impl TimelineEvent {
    const ALL: [Self; 11] = [
        Self::Joined,
        Self::Cached,
        Self::Slowdown,
        Self::Throttled,
        Self::Unchanged,
        Self::Eligible,
        Self::Retried,
        Self::DeadlineSkipped,
        Self::Recovered,
        Self::Partial,
        Self::Cancelled,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Joined => "joined",
            Self::Cached => "cached",
            Self::Slowdown => "slowdown",
            Self::Throttled => "throttled",
            Self::Unchanged => "unchanged",
            Self::Eligible => "eligible",
            Self::Retried => "retried",
            Self::DeadlineSkipped => "deadline_skipped",
            Self::Recovered => "recovered",
            Self::Partial => "partial",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Default)]
struct TimelineCounts {
    attempts: [AtomicU64; XPage::ALL.len()],
    scans: [AtomicU64; CollectionResult::ALL.len()],
    events: [AtomicU64; TimelineEvent::ALL.len()],
}

const POST_OUTCOMES: [PostStatus; 5] = [
    PostStatus::NotRelevant,
    PostStatus::Relevant,
    PostStatus::Matched,
    PostStatus::JudgeFailed,
    PostStatus::MatchFailed,
];

#[derive(Debug, Default)]
pub struct Metrics {
    rows: [AtomicU64; 5],
    posts: [AtomicU64; 5],
    cycles: [AtomicU64; 3],
    collections: [AtomicU64; CollectionResult::ALL.len()],
    last_completed: AtomicU64,
    last_collection_completed: AtomicU64,
    last_collection_stored: AtomicU64,
    x_counter_start: f64,
    x_pages: Box<[XPages]>,
    timelines: [TimelineCounts; TimelineTask::ALL.len()],
}

#[derive(Debug)]
struct XPages {
    channel_id: String,
    routes: [RoutePages; Route::ALL.len()],
}

#[derive(Debug, Default)]
struct RoutePages {
    counts: [AtomicU64; XPage::ALL.len()],
    succeeded_episodes: AtomicU64,
    failed_episodes: AtomicU64,
}

impl Metrics {
    pub(super) fn new(targets: &[Target]) -> Self {
        let mut channels = std::collections::HashSet::new();
        Self {
            x_counter_start: (OffsetDateTime::now_utc() - OffsetDateTime::UNIX_EPOCH)
                .as_seconds_f64(),
            x_pages: targets
                .iter()
                .filter(|target| !target.x_user_id.is_empty())
                .filter(|target| channels.insert(target.channel_id.as_str()))
                .map(|target| XPages {
                    channel_id: target.channel_id.clone(),
                    routes: Default::default(),
                })
                .collect(),
            ..Self::default()
        }
    }

    pub(super) fn rows(&self, result: RowsResult) {
        let index = RowsResult::ALL
            .iter()
            .position(|&r| r == result)
            .unwrap_or(0);
        self.rows[index].fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn post(&self, status: PostStatus) {
        if let Some(index) = POST_OUTCOMES.iter().position(|&s| s == status) {
            self.posts[index].fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(super) fn cycle(&self, result: CycleResult) {
        let index = CycleResult::ALL
            .iter()
            .position(|&r| r == result)
            .unwrap_or(0);
        self.cycles[index].fetch_add(1, Ordering::Relaxed);
    }

    fn route_pages(&self, route: Route, channel_id: &str) -> Option<&RoutePages> {
        self.x_pages
            .iter()
            .find(|pages| pages.channel_id == channel_id)
            .map(|pages| &pages.routes[route as usize])
    }

    pub(super) fn x_page(&self, route: Route, channel_id: &str, result: XPage) {
        if let Some(pages) = self.route_pages(route, channel_id) {
            pages.counts[result as usize].fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn page_episode(&self, route: Route, channel_id: &str, succeeded: bool) {
        if let Some(pages) = self.route_pages(route, channel_id) {
            let count = if succeeded {
                &pages.succeeded_episodes
            } else {
                &pages.failed_episodes
            };
            count.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn attempt(&self, task: TimelineTask, channel_id: &str, result: XPage) {
        self.x_page(task.route(), channel_id, result);
        self.timelines[task as usize].attempts[result as usize].fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn scan(&self, task: TimelineTask, result: CollectionResult) {
        self.timelines[task as usize].scans[result as usize].fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn timeline_event(&self, task: TimelineTask, event: TimelineEvent) {
        self.timelines[task as usize].events[event as usize].fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn collection(&self, result: CollectionResult) {
        self.collections[result as usize].fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn completed_at(&self, unix_seconds: i64) {
        store_timestamp(&self.last_completed, unix_seconds);
    }

    pub(super) fn collection_completed_at(&self, unix_seconds: i64) {
        store_timestamp(&self.last_collection_completed, unix_seconds);
    }

    pub(super) fn collection_stored_at(&self, unix_seconds: i64) {
        store_timestamp(&self.last_collection_stored, unix_seconds);
    }

    fn export_collection(&self, families: &mut Families) {
        for result in CollectionResult::ALL {
            families.add_count(
                Metric::counter(
                    "hololive_schedule_poster_collection_total",
                    "Schedule poster collection coverage outcomes.",
                ),
                &[("result", result.label())],
                self.collections[result as usize].load(Ordering::Relaxed),
            );
        }
        families.add(
            Metric::gauge(
                "hololive_schedule_poster_collection_last_completed_timestamp_seconds",
                "Unix time of the last fully collected schedule poster change range.",
            ),
            &[],
            f64::from_bits(self.last_collection_completed.load(Ordering::Relaxed)),
        );
        families.add(
            Metric::gauge(
                "hololive_schedule_poster_collection_last_stored_timestamp_seconds",
                "Unix time of the last successfully stored schedule poster change collection.",
            ),
            &[],
            f64::from_bits(self.last_collection_stored.load(Ordering::Relaxed)),
        );
    }

    fn export_timelines(&self, families: &mut Families) {
        for (task, counts) in TimelineTask::ALL.iter().zip(&self.timelines) {
            for result in XPage::ALL {
                families.add_count(
                    Metric::counter(
                        "hololive_schedule_poster_x_attempts_total",
                        "Physical X timeline page attempts by initiating task and result.",
                    ),
                    &[("task", task.label()), ("result", result.label())],
                    counts.attempts[result as usize].load(Ordering::Relaxed),
                );
            }
            for result in CollectionResult::ALL {
                families.add_count(
                    Metric::counter(
                        "hololive_schedule_poster_x_scans_total",
                        "X timeline coverage outcomes per task and account scan before storage.",
                    ),
                    &[("task", task.label()), ("result", result.label())],
                    counts.scans[result as usize].load(Ordering::Relaxed),
                );
            }
            for event in TimelineEvent::ALL {
                families.add_count(
                    Metric::counter(
                        "hololive_schedule_poster_x_events_total",
                        "X timeline page reuse, pacing, retry and scan events by task.",
                    ),
                    &[("task", task.label()), ("event", event.label())],
                    counts.events[event as usize].load(Ordering::Relaxed),
                );
            }
        }
    }

    pub fn export(&self, families: &mut Families) {
        for (result, count) in RowsResult::ALL.iter().zip(&self.rows) {
            families.add_count(
                ROWS,
                &[("result", result.label())],
                count.load(Ordering::Relaxed),
            );
        }
        for (status, count) in POST_OUTCOMES.iter().zip(&self.posts) {
            families.add_count(
                POSTS,
                &[("outcome", status.as_str())],
                count.load(Ordering::Relaxed),
            );
        }
        for (result, count) in CycleResult::ALL.iter().zip(&self.cycles) {
            families.add_count(
                CHANGE_CYCLES,
                &[("result", result.label())],
                count.load(Ordering::Relaxed),
            );
        }
        families.add(
            CHANGE_LAST_COMPLETED,
            &[],
            f64::from_bits(self.last_completed.load(Ordering::Relaxed)),
        );
        self.export_collection(families);
        self.export_timelines(families);
        if self.x_pages.is_empty() {
            return;
        }
        families.add(
            Metric::gauge(
                "hololive_schedule_poster_x_counter_start_timestamp_seconds",
                "Unix time when the current X page counters were initialized.",
            ),
            &[],
            self.x_counter_start,
        );
        for channel in &self.x_pages {
            for (route, pages) in Route::ALL.iter().zip(&channel.routes) {
                pages.export(families, &channel.channel_id, *route);
            }
        }
    }
}

impl RoutePages {
    fn export(&self, families: &mut Families, channel_id: &str, route: Route) {
        for (result, count) in [
            (XPage::Succeeded, &self.succeeded_episodes),
            (XPage::Failed, &self.failed_episodes),
        ] {
            families.add_count(
                X_PAGE_EPISODES,
                &[
                    ("channel_id", channel_id),
                    ("route", route.label()),
                    ("result", result.label()),
                ],
                count.load(Ordering::Relaxed),
            );
        }
        for (result, count) in XPage::ALL.iter().zip(&self.counts) {
            families.add_count(
                X_PAGES,
                &[
                    ("channel_id", channel_id),
                    ("route", route.label()),
                    ("result", result.label()),
                ],
                count.load(Ordering::Relaxed),
            );
        }
    }
}

fn store_timestamp(target: &AtomicU64, unix_seconds: i64) {
    #[expect(
        clippy::cast_precision_loss,
        reason = "unix seconds fit the gauge's f64 exactly"
    )]
    let value = unix_seconds as f64;
    target.store(value.to_bits(), Ordering::Relaxed);
}
