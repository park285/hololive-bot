use hololive_render::schedulecard::Template;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};

use super::Error;

const MAX_WEEK_DAYS: i64 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown {0} value")]
pub struct ParseLabelError(&'static str);

macro_rules! labeled {
    ($name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $label),+
                }
            }
        }

        impl std::str::FromStr for $name {
            type Err = ParseLabelError;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                match value {
                    $($label => Ok(Self::$variant),)+
                    _ => Err(ParseLabelError(stringify!($name))),
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

labeled!(ReviewStatus {
    Pending => "pending_review",
    Confirmed => "confirmed",
    Rejected => "rejected",
    Expired => "expired",
});

labeled!(Reviewer {
    Auto => "auto",
    Admin => "admin",
});

labeled!(ReviewRequestReason {
    Uncertain => "uncertain",
    Unjudgeable => "unjudgeable",
    ImageChanged => "image_changed",
    PeriodUnread => "period_unread",
    WeekRejected => "week_rejected",
    WeekOverlapping => "week_overlapping",
    Stale => "stale",
    AutoReviewOff => "auto_review_off",
});

labeled!(RowsStatus {
    Pending => "pending",
    Succeeded => "succeeded",
    Failed => "failed",
});

labeled!(RowStatus {
    Planned => "planned",
    Tentative => "tentative",
    Cancelled => "cancelled",
    Off => "off",
});

labeled!(PostStatus {
    Unjudged => "unjudged",
    NotRelevant => "not_relevant",
    JudgeFailed => "judge_failed",
    Relevant => "relevant",
    Matched => "matched",
    MatchFailed => "match_failed",
    Revoked => "revoked",
});

labeled!(PostKind {
    Announce => "announce",
    Change => "change",
    Cancel => "cancel",
    Weekly => "weekly",
    Other => "other",
});

labeled!(ChangeKind {
    Same => "same",
    TimeChanged => "time_changed",
    Confirmed => "confirmed",
    Tentative => "tentative",
    Cancelled => "cancelled",
    Off => "off",
    Added => "added",
    Moved => "moved",
    MovedOut => "moved_out",
    ContentChanged => "content_changed",
    Rejected => "rejected",
});

impl ChangeKind {
    pub const fn applied(self) -> bool {
        !matches!(self, Self::Same | Self::Rejected)
    }
}

labeled!(NoticeKind {
    Published => "published",
    Changed => "changed",
});

labeled!(NoticeStatus {
    Sent => "sent",
    Skipped => "skipped",
});

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settlement {
    pub status: NoticeStatus,
    pub rooms: i32,
    pub absorb_siblings: bool,
    pub rendered_extraction: Option<OffsetDateTime>,
    pub rendered_posts: Option<Vec<i64>>,
    pub rendered_revisions: Option<serde_json::Value>,
}

impl Settlement {
    #[must_use]
    pub fn rendered(mut self, schedule: &PublishedSchedule, revisions: &serde_json::Value) -> Self {
        self.rendered_revisions = Some(revisions.clone());
        self.rendered_extraction = Some(schedule.extracted_at);
        self.rendered_posts = Some(
            schedule
                .changes
                .iter()
                .filter(|change| change.kind.applied())
                .map(|change| change.post_id)
                .collect(),
        );
        self
    }

    pub const fn sent(rooms: i32, absorb_siblings: bool) -> Self {
        Self {
            status: NoticeStatus::Sent,
            rooms,
            absorb_siblings,
            rendered_extraction: None,
            rendered_posts: None,
            rendered_revisions: None,
        }
    }

    pub const fn skipped() -> Self {
        Self {
            status: NoticeStatus::Skipped,
            rooms: 0,
            absorb_siblings: false,
            rendered_extraction: None,
            rendered_posts: None,
            rendered_revisions: None,
        }
    }
}

labeled!(ImageType {
    Jpeg => "image/jpeg",
    Png => "image/png",
    Webp => "image/webp",
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoConfirm {
    Confirmed { revision: i64 },
    Expired { revision: i64 },
    Overlapping,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeTarget {
    All,
    Channel(String),
    Member(i32),
}

impl ChangeTarget {
    pub(super) fn channel(channel_id: String) -> Self {
        if channel_id.is_empty() {
            Self::All
        } else {
            Self::Channel(channel_id)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Week {
    start: Date,
    end: Date,
}

impl Week {
    pub fn new(start: Date, end: Date) -> Result<Self, Error> {
        let days = (end - start).whole_days();
        if !(0..=MAX_WEEK_DAYS).contains(&days) {
            return Err(Error::InvalidWeek);
        }
        Ok(Self { start, end })
    }

    pub const fn start(self) -> Date {
        self.start
    }

    pub const fn end(self) -> Date {
        self.end
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub mime: ImageType,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub id: i64,
    pub channel_id: String,
    pub x_user_id: String,
    pub post_url: String,
    pub image_url: String,
    pub text_excerpt: String,
    pub posted_at: OffsetDateTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Poster {
    pub candidate: Candidate,
    pub review_status: ReviewStatus,
    pub week: Option<Week>,
    pub reviewed_at: Option<OffsetDateTime>,
    pub reviewed_by: Option<Reviewer>,
    pub review_request_reason: Option<ReviewRequestReason>,
    pub revision: i64,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub rows_status: RowsStatus,
    pub rows_error: String,
    pub rows_extracted_at: Option<OffsetDateTime>,
    pub rows_count: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewCandidate {
    pub id: i64,
    pub channel_id: String,
    pub image_url: String,
    pub image_sha256: String,
    pub posted_at: OffsetDateTime,
    pub revision: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub pending_count: i64,
    pub latest_candidate_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThumbnailCandidate {
    pub channel_id: String,
    pub video_id: String,
    pub image: Image,
    pub posted_at: OffsetDateTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManualUpload {
    pub channel_id: String,
    pub post_url: String,
    pub image: Image,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Term {
    pub source: String,
    pub ko: String,
    pub basis: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub ordinal: i32,
    pub day: Date,
    pub start: String,
    pub end: String,
    pub tz: String,
    pub source_zone: String,
    pub status: RowStatus,
    pub source_text: String,
    pub badges: Vec<String>,
    pub title_ko: String,
    pub with_ko: Vec<String>,
    pub place_ko: String,
    pub tags_ko: Vec<String>,
    pub note_ko: String,
    pub terms: Vec<Term>,
    pub doubt_ko: String,
    pub warnings: Vec<String>,
    pub edited_at: Option<OffsetDateTime>,
}

impl Row {
    pub fn new(day: Date, status: RowStatus, source_text: impl Into<String>) -> Self {
        Self {
            ordinal: 0,
            day,
            start: String::new(),
            end: String::new(),
            tz: String::new(),
            source_zone: String::new(),
            status,
            source_text: source_text.into(),
            badges: Vec::new(),
            title_ko: String::new(),
            with_ko: Vec::new(),
            place_ko: String::new(),
            tags_ko: Vec::new(),
            note_ko: String::new(),
            terms: Vec::new(),
            doubt_ko: String::new(),
            warnings: Vec::new(),
            edited_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRows {
    pub id: i64,
    pub channel_id: String,
    pub image_url: String,
    pub image_sha256: String,
    pub week: Week,
    pub rows_revision: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub post_id: i64,
    pub item: i32,
    pub posted_at: Option<OffsetDateTime>,
    pub recorded_at: Option<OffsetDateTime>,
    pub kind: ChangeKind,
    pub reason: String,
    pub slot: i32,
    pub target_post_id: i64,
    pub target_item: i32,
    pub day: Option<Date>,
    pub start: Option<String>,
    pub status: Option<RowStatus>,
    pub text: String,
    pub title_ko: String,
    pub with_ko: Vec<String>,
    pub place_ko: String,
    pub tags_ko: Vec<String>,
    pub note_ko: String,
    pub terms: Vec<Term>,
    pub doubt_ko: String,
    pub warnings: Vec<String>,
    pub edited_at: Option<OffsetDateTime>,
}

impl Change {
    pub const fn new(post_id: i64, item: i32, kind: ChangeKind) -> Self {
        Self {
            post_id,
            item,
            posted_at: None,
            recorded_at: None,
            kind,
            reason: String::new(),
            slot: 0,
            target_post_id: 0,
            target_item: 0,
            day: None,
            start: None,
            status: None,
            text: String::new(),
            title_ko: String::new(),
            with_ko: Vec::new(),
            place_ko: String::new(),
            tags_ko: Vec::new(),
            note_ko: String::new(),
            terms: Vec::new(),
            doubt_ko: String::new(),
            warnings: Vec::new(),
            edited_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedSchedule {
    pub poster_id: i64,
    pub week: Week,
    pub extracted_at: OffsetDateTime,
    pub posted_at: OffsetDateTime,
    pub rows_pending: bool,
    pub rows_day_shift: i32,
    pub rows: Vec<Row>,
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PosterSchedule {
    pub poster_id: i64,
    pub confirmed: bool,
    pub week: Option<Week>,
    pub extracted_at: Option<OffsetDateTime>,
    pub posted_at: OffsetDateTime,
    pub rows_pending: bool,
    pub rows_day_shift: i32,
    pub today_poster_id: Option<i64>,
    pub rows: Vec<Row>,
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub row: Row,
    pub number: i32,
    pub added_post_id: i64,
    pub added_item: i32,
    pub orig_day: Option<Date>,
    pub orig_start: String,
    pub moved_to: Option<Date>,
    pub time_changed: bool,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub change: Change,
    pub prev_day: Option<Date>,
    pub prev_start: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Matched {
    pub poster_id: i64,
    pub rows_at: OffsetDateTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Post {
    pub id: i64,
    pub posted_at: OffsetDateTime,
    pub body: String,
    pub status: PostStatus,
    pub kind: Option<PostKind>,
    pub created_at: OffsetDateTime,
    pub matched: Option<Matched>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PostAnswer {
    pub schedule_info: f64,
    pub kind: PostKind,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PostDecision {
    pub status: PostStatus,
    pub reason: String,
    pub answer: Option<PostAnswer>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchResult {
    pub status: PostStatus,
    pub reason: String,
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PosterPost {
    pub id: i64,
    pub posted_at: OffsetDateTime,
    pub text_excerpt: String,
    pub status: PostStatus,
    pub reason: String,
    pub current: bool,
    pub revocable: bool,
    pub restorable: bool,
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub id: i64,
    pub kind: NoticeKind,
    pub poster_id: i64,
    pub channel_id: String,
    pub post_id: Option<i64>,
    pub post_url: Option<String>,
    pub created_at: OffsetDateTime,
    pub claimed_at: OffsetDateTime,
    pub lease_until: OffsetDateTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Memo {
    pub body: String,
    pub revision: i64,
    pub updated_at: Option<OffsetDateTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKey {
    Row(i32),
    Added { post_id: i64, item: i32 },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Korean {
    pub title_ko: String,
    pub with_ko: Vec<String>,
    pub place_ko: String,
    pub tags_ko: Vec<String>,
    pub note_ko: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfficialStream {
    pub video_id: String,
    pub title: String,
    pub starts_at: OffsetDateTime,
    pub guests: Vec<String>,
    pub channel_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotEdit {
    pub key: SlotKey,
    pub seen: OffsetDateTime,
    pub korean: Korean,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommunityScan {
    pub channel_ids: Vec<String>,
    pub since: OffsetDateTime,
    pub text_pattern: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardRequest {
    pub member_id: i32,
    pub channel_id: String,
    pub on: Date,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub schedule: PublishedSchedule,
    pub template: Template,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeCard {
    pub card: Card,
    pub revisions: serde_json::Value,
    pub changed_posts: Vec<i64>,
}
