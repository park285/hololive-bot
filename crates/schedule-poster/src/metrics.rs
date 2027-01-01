use std::sync::atomic::{AtomicU64, Ordering};

use hololive_api_shared::scheduleposter::PostStatus;
use hololive_shared::metrics::{Families, Metric};
use time::OffsetDateTime;

use super::config::Target;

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
    "Schedule poster reads of collected X timelines per target channel and list by result.",
);
const X_PAGE_EPISODES: Metric<'static> = Metric::counter(
    "hololive_schedule_poster_x_page_episodes_total",
    "Same count as hololive_schedule_poster_x_pages_total, kept for the alert rules that read this name.",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum CycleResult {
    Completed,
    Paused,
    StoreError,
}

impl CycleResult {
    const ALL: [Self; 3] = [Self::Completed, Self::Paused, Self::StoreError];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum CollectionResult {
    Completed,
    SourceError,
}

impl CollectionResult {
    const ALL: [Self; 2] = [Self::Completed, Self::SourceError];

    pub(crate) const fn of(complete: bool) -> Self {
        if complete {
            Self::Completed
        } else {
            Self::SourceError
        }
    }
}

#[derive(Clone, Copy, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
enum Route {
    Statuses,
    Media,
}

impl Route {
    const ALL: [Self; 2] = [Self::Statuses, Self::Media];
}

#[derive(Clone, Copy, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
enum XPage {
    Succeeded,
    Failed,
}

impl XPage {
    const ALL: [Self; 2] = [Self::Succeeded, Self::Failed];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum TimelineTask {
    Collect,
    Changes,
}

impl TimelineTask {
    const ALL: [Self; 2] = [Self::Collect, Self::Changes];

    const fn route(self) -> Route {
        match self {
            Self::Collect => Route::Media,
            Self::Changes => Route::Statuses,
        }
    }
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
    scans: [[AtomicU64; CollectionResult::ALL.len()]; TimelineTask::ALL.len()],
}

#[derive(Debug)]
struct XPages {
    channel_id: String,
    routes: [RoutePages; Route::ALL.len()],
}

#[derive(Debug, Default)]
struct RoutePages {
    reads: [AtomicU64; XPage::ALL.len()],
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

    pub(crate) fn timeline(&self, task: TimelineTask, channel_id: &str, complete: bool) {
        let result = CollectionResult::of(complete);
        self.scans[task as usize][result as usize].fetch_add(1, Ordering::Relaxed);
        let read = if complete {
            XPage::Succeeded
        } else {
            XPage::Failed
        };
        if let Some(pages) = self
            .x_pages
            .iter()
            .find(|pages| pages.channel_id == channel_id)
        {
            pages.routes[task.route() as usize].reads[read as usize]
                .fetch_add(1, Ordering::Relaxed);
        }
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
                &[("result", result.into_str())],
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

    fn export_scans(&self, families: &mut Families) {
        for (task, scans) in TimelineTask::ALL.iter().zip(&self.scans) {
            for (result, count) in CollectionResult::ALL.iter().zip(scans) {
                families.add_count(
                    Metric::counter(
                        "hololive_schedule_poster_x_scans_total",
                        "Collected X timeline coverage outcomes per task and account read.",
                    ),
                    &[("task", task.into_str()), ("result", result.into_str())],
                    count.load(Ordering::Relaxed),
                );
            }
        }
    }

    pub fn export(&self, families: &mut Families) {
        for (result, count) in RowsResult::ALL.iter().zip(&self.rows) {
            families.add_count(
                ROWS,
                &[("result", result.into_str())],
                count.load(Ordering::Relaxed),
            );
        }
        for (status, count) in POST_OUTCOMES.iter().zip(&self.posts) {
            families.add_count(
                POSTS,
                &[("outcome", status.into_str())],
                count.load(Ordering::Relaxed),
            );
        }
        for (result, count) in CycleResult::ALL.iter().zip(&self.cycles) {
            families.add_count(
                CHANGE_CYCLES,
                &[("result", result.into_str())],
                count.load(Ordering::Relaxed),
            );
        }
        families.add(
            CHANGE_LAST_COMPLETED,
            &[],
            f64::from_bits(self.last_completed.load(Ordering::Relaxed)),
        );
        self.export_collection(families);
        self.export_scans(families);
        if self.x_pages.is_empty() {
            return;
        }
        families.add(
            Metric::gauge(
                "hololive_schedule_poster_x_counter_start_timestamp_seconds",
                "Unix time when the current X timeline read counters were initialized.",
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
        for metric in [X_PAGE_EPISODES, X_PAGES] {
            for (result, count) in XPage::ALL.iter().zip(&self.reads) {
                families.add_count(
                    metric,
                    &[
                        ("channel_id", channel_id),
                        ("route", route.into_str()),
                        ("result", result.into_str()),
                    ],
                    count.load(Ordering::Relaxed),
                );
            }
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
