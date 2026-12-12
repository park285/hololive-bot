use std::sync::atomic::{AtomicU64, Ordering};

use hololive_shared::exposition::{Families, Metric};

use super::config::Target;
use crate::scheduleposter::PostStatus;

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
    "Schedule poster X timeline page fetches per target channel by result.",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowsResult {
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
pub(super) enum CycleResult {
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
pub(super) enum CollectionResult {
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
pub(super) enum XPage {
    Succeeded,
    Failed,
}

impl XPage {
    const ALL: [Self; 2] = [Self::Succeeded, Self::Failed];

    const fn label(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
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
    x_pages: Box<[XPages]>,
}

#[derive(Debug)]
struct XPages {
    channel_id: String,
    counts: [AtomicU64; 2],
}

impl Metrics {
    pub(super) fn new(targets: &[Target]) -> Self {
        Self {
            x_pages: targets
                .iter()
                .filter(|target| !target.x_user_id.is_empty())
                .map(|target| XPages {
                    channel_id: target.channel_id.clone(),
                    counts: Default::default(),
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

    pub(super) fn x_page(&self, channel_id: &str, result: XPage) {
        let Some(pages) = self
            .x_pages
            .iter()
            .find(|pages| pages.channel_id == channel_id)
        else {
            return;
        };
        let index = XPage::ALL.iter().position(|&r| r == result).unwrap_or(0);
        pages.counts[index].fetch_add(1, Ordering::Relaxed);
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
        for pages in &self.x_pages {
            for (result, count) in XPage::ALL.iter().zip(&pages.counts) {
                families.add_count(
                    X_PAGES,
                    &[
                        ("channel_id", &pages.channel_id),
                        ("result", result.label()),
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
