use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_db::postgres::{self, Lease, Pool, Tx, TxOptions};

mod apply;
mod attendance;
mod collected;
mod image;
mod notices;
mod official;
mod participants;
mod pg;
mod polish;
mod posts;
mod review;
mod rows;
mod sql;
#[cfg(test)]
mod tests;
mod types;
pub mod xtimeline;

pub use apply::{
    ATTACHED_PHOTO_HEAD, JST, MAX_CHANGE_ITEMS, MAX_CHANGE_TEXT_CHARS, MAX_POST_CHARS,
    OFFICIAL_POST_HEAD, WEEKLY_POST_HEAD, WEEKLY_POST_MIN, apply_changes, normalize_day_time,
    post_url, split_attached_photo, validate_changes, watch_url, weekly_source_url,
};
pub use attendance::{Attendance, CollabInput, CollabOutcome};
pub use collected::{
    COLLECTED_POST_URL, CollectedExpected, CollectedPosterSnapshot, CollectedRawStream,
    CollectedSaveOutcome, CollectedSaveRequest, CollectedWeekState, StreamStatus,
    collected_poster_id, start_gap_between,
};
pub use image::sniff_image;
pub use official::{StreamCorrection, StreamPost};
pub use participants::Participants;
pub use polish::{MAX_MEMO_CHARS, valid_memo};
pub use posts::{PostSources, WeeklyPost, XPosts};
pub use rows::{MAX_ROWS, validate_rows};
pub use types::{
    AutoConfirm, Candidate, CardRequest, Change, ChangeKind, ChangeTarget, CommunityScan, Image,
    ImageType, Korean, ManualUpload, MatchResult, Matched, Memo, Notice, NoticeCard, NoticeKind,
    NoticeStatus, OfficialStream, PendingRows, Post, PostAnswer, PostDecision, PostKind,
    PostStatus, Poster, PosterPost, PosterSchedule, PublishedSchedule, ReviewCandidate,
    ReviewRequestReason, ReviewStatus, Reviewer, Row, RowStatus, RowsStatus, Settlement, Slot,
    SlotEdit, SlotKey, Step, Summary, Term, ThumbnailCandidate, Week,
};

const STORE_DEADLINE: Duration = Duration::from_secs(10);
const MAX_LIST_LIMIT: i64 = 100;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("schedule poster not found")]
    NotFound,
    #[error("schedule poster revision conflict")]
    RevisionConflict,
    #[error("schedule poster notice lease lost")]
    LeaseLost,
    #[error("schedule poster state does not allow this change")]
    InvalidState,
    #[error("schedule poster week is out of range")]
    InvalidWeek,
    #[error("schedule poster member not found")]
    UnknownMember,
    #[error("schedule poster translation memo is invalid")]
    InvalidMemo,
    #[error("schedule poster korean fields are invalid: {0}")]
    InvalidKorean(&'static str),
    #[error("{0}")]
    Invalid(String),
    #[error("schedule poster image must be JPEG, PNG or WebP")]
    UnsupportedImage,
    #[error("{what}: unexpected stored value {value:?}")]
    Corrupt { what: &'static str, value: String },
    #[error("{action}")]
    Db {
        action: &'static str,
        #[source]
        source: postgres::Error,
    },
}

const fn db(action: &'static str) -> impl FnOnce(postgres::Error) -> Error {
    move |source| Error::Db { action, source }
}

type OnChanged = Arc<dyn Fn(ChangeTarget) + Send + Sync>;

#[derive(Clone)]
pub struct Store {
    pool: Pool,
    deadline: Duration,
    on_changed: Option<OnChanged>,
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("pool", &self.pool)
            .field("deadline", &self.deadline)
            .finish_non_exhaustive()
    }
}

impl Store {
    pub const fn new(pool: Pool) -> Self {
        Self {
            pool,
            deadline: STORE_DEADLINE,
            on_changed: None,
        }
    }

    #[must_use]
    pub fn on_changed(mut self, notify: impl Fn(ChangeTarget) + Send + Sync + 'static) -> Self {
        self.on_changed = Some(Arc::new(notify));
        self
    }

    fn notify(&self, target: ChangeTarget) {
        if let Some(notify) = &self.on_changed {
            notify(target);
        }
    }

    async fn lease(&self) -> Result<Lease, Error> {
        self.pool
            .acquire_until(Instant::now() + self.deadline)
            .await
            .map_err(db("acquire schedule poster database connection"))
    }
}

async fn begin(lease: &mut Lease, options: TxOptions) -> Result<Tx<'_>, Error> {
    lease
        .transaction_with(options)
        .await
        .map_err(db("begin schedule poster transaction"))
}

async fn finish<T>(tx: Tx<'_>, result: Result<T, Error>) -> Result<T, Error> {
    match result {
        Ok(value) => {
            tx.commit()
                .await
                .map_err(db("commit schedule poster transaction"))?;
            Ok(value)
        }
        Err(error) => {
            tx.rollback().await.ok();
            Err(error)
        }
    }
}

const fn read_only() -> TxOptions {
    TxOptions {
        isolation: Some(postgres::IsolationLevel::RepeatableRead),
        read_only: true,
        deferrable: false,
    }
}

fn list_limit(limit: i64) -> i64 {
    limit.clamp(1, MAX_LIST_LIMIT)
}

const fn mutation_outcome(
    current: Option<i64>,
    updated: Option<i64>,
    expected_revision: i64,
) -> Result<i64, Error> {
    match (current, updated) {
        (None, _) => Err(Error::NotFound),
        (_, Some(updated)) => Ok(updated),
        (Some(current), None) if current != expected_revision => Err(Error::RevisionConflict),
        _ => Err(Error::InvalidState),
    }
}
