use std::sync::LazyLock;

use hololive_db::postgres::{Statement, Template};

pub(super) const MAX_LIST_LIMIT: i64 = 100;

macro_rules! asset {
    ($name:literal) => {
        Statement::asset(include_str!(concat!("queries/", $name, ".sql")))
    };
}

macro_rules! filled {
    ($name:literal, $marker:literal, $fragment:expr) => {
        LazyLock::new(|| {
            Template::asset(include_str!(concat!("queries/", $name, ".sql"))).fill(
                concat!("/* fragment:", $marker, " */"),
                &Template::asset($fragment),
            )
        })
    };
}

const POST_WINDOW: &str = include_str!("queries/post_window.sql");
const NOTICE_REVISION: &str = include_str!("queries/notice_revision.sql");
const CURRENT_CHANGE: &str = include_str!("queries/current_change.sql");
const PUBLISHED_POSTER_SQL: &str = include_str!("queries/published_poster.sql");
const SCHEDULE_COLUMNS: &str = include_str!("queries/schedule_columns.sql");
const NOTICE_POSTER: &str = include_str!("queries/notice_poster.sql");

pub(super) const CLAIM_COLLAB: Statement = asset!("claim_collab");
pub(super) const SETTLE_COLLAB: Statement = asset!("settle_collab");
pub(super) const CLAIM_NOTICE: Statement = asset!("claim_notice");
pub(super) const COLLECTED_GUEST_STREAMS: Statement = asset!("collected_guest_streams");
pub(super) const COLLECTED_MEMBER_STREAMS: Statement = asset!("collected_member_streams");
pub(super) const COLLECTED_POSTER_ROWS: Statement = asset!("collected_poster_rows");
pub(super) const COLLECTED_WEEK_STATE: Statement = asset!("collected_week_state");
pub(super) const CONFIRM: Statement = asset!("confirm");
pub(super) const DELETE_CHANGES: Statement = asset!("delete_changes");
pub(super) const DELETE_ROWS: Statement = asset!("delete_rows");
pub(super) const EXPIRE_CANDIDATE: Statement = asset!("expire_candidate");
pub(super) const EXPIRE_COLLECTED_FOR_WEEK: Statement = asset!("expire_collected_for_week");
pub(super) const EXPIRE_COLLECTED_POSTER: Statement = asset!("expire_collected_poster");
pub(super) const EXPIRE_PENDING: Statement = asset!("expire_pending");
pub(super) const GET: Statement = asset!("get");
pub(super) const HAND_OVER_UNREVIEWED: Statement = asset!("hand_over_unreviewed");
pub(super) const HAS_OFFICIAL_WEEK_POSTER: Statement = asset!("has_official_week_poster");
pub(super) const IMAGE: Statement = asset!("image");
pub(super) const INSERT_CANDIDATES: Statement = asset!("insert_candidates");
pub(super) const INSERT_CHANGES: Statement = asset!("insert_changes");
pub(super) const INSERT_COMMUNITY_CANDIDATES: Statement = asset!("insert_community_candidates");
pub(super) const INSERT_MANUAL: Statement = asset!("insert_manual");
pub(super) const INSERT_NOTICE: Statement = asset!("insert_notice");
pub(super) static INSERT_POSTS: LazyLock<Statement> =
    filled!("insert_posts", "post_window", POST_WINDOW);
pub(super) const INSERT_ROWS: Statement = asset!("insert_rows");
pub(super) const INSERT_THUMBNAIL_CANDIDATES: Statement = asset!("insert_thumbnail_candidates");
pub(super) const LIST: Statement = asset!("list");
pub(super) const LIST_WEEK: Statement = asset!("list_week");
pub(super) const LOCK_CHANNEL_CONFIRM: Statement = asset!("lock_channel_confirm");
pub(super) const LOCK_CHANNEL_NAME: Statement = asset!("lock_channel_name");
pub(super) const LOCK_COLLECTED_POSTER: Statement = asset!("lock_collected_poster");
pub(super) const LOCK_POSTER_SCHEDULE: Statement = asset!("lock_poster_schedule");
pub(super) const LOCK_UNREVIEWED_CANDIDATE: Statement = asset!("lock_unreviewed_candidate");
pub(super) const MEMO: Statement = asset!("memo");
pub(super) static NOTICE_CHANGE_POSTS: LazyLock<Statement> =
    filled!("notice_change_posts", "current_change", CURRENT_CHANGE);
pub(super) static NOTICE_REVISIONS: LazyLock<Statement> =
    filled!("notice_revisions", "notice_revision", NOTICE_REVISION);
pub(super) const OFFICIAL_GUEST_VIDEOS: Statement = asset!("official_guest_videos");
pub(super) const OFFICIAL_STREAMS: Statement = asset!("official_streams");
pub(super) const TARGET_UPCOMING_STREAMS: Statement = asset!("target_upcoming_streams");
pub(super) static STREAM_POSTS: LazyLock<Statement> =
    filled!("stream_posts", "post_window", POST_WINDOW);
pub(super) static CORRECT_STREAM_POSTS: LazyLock<Statement> =
    filled!("correct_stream_posts", "post_window", POST_WINDOW);
pub(super) static SYNC_STREAM_ANCHORS: LazyLock<Statement> =
    filled!("sync_stream_anchors", "post_window", POST_WINDOW);
pub(super) static PENDING_POSTS: LazyLock<Statement> =
    filled!("pending_posts", "post_window", POST_WINDOW);
pub(super) const PENDING_ROWS: Statement = asset!("pending_rows");
pub(super) const POLISH_CHANGE: Statement = asset!("polish_change");
pub(super) const POLISH_ROW: Statement = asset!("polish_row");
pub(super) const POSTER_POST_CHANGES: Statement = asset!("poster_post_changes");
pub(super) static POSTER_POSTS: LazyLock<Statement> =
    filled!("poster_posts", "post_window", POST_WINDOW);
pub(super) const POSTER_ROWS: Statement = asset!("poster_rows");
pub(super) const POSTER_SCHEDULE: Statement = asset!("poster_schedule");
pub(super) const PUBLISHED_CHANGES: Statement = asset!("published_changes");
pub(super) const PURGE_POSTS: Statement = asset!("purge_posts");
pub(super) const WANT_X_TIMELINES: Statement = asset!("want_x_timelines");
pub(super) const X_TIMELINE: Statement = asset!("x_timeline");
pub(super) const PURGE: Statement = asset!("purge");
pub(super) const RECORD_COLLECTED_ROWS_FAILURE: Statement = asset!("record_collected_rows_failure");
pub(super) const RECORD_DECISION: Statement = asset!("record_decision");
pub(super) static RECORD_MATCH: LazyLock<Statement> =
    filled!("record_match", "post_window", POST_WINDOW);
pub(super) const RECORD_ROWS_FAILURE: Statement = asset!("record_rows_failure");
pub(super) const RECORD_ROWS: Statement = asset!("record_rows");
pub(super) const REJECT: Statement = asset!("reject");
pub(super) const REQUEST_REVIEW: Statement = asset!("request_review");
pub(super) const REQUEST_ROWS: Statement = asset!("request_rows");
pub(super) const REQUEUE_LATER_POSTS: Statement = asset!("requeue_later_posts");
pub(super) static RESTORE_POST: LazyLock<Statement> =
    filled!("restore_post", "post_window", POST_WINDOW);
pub(super) static REVOKE_POST: LazyLock<Statement> =
    filled!("revoke_post", "post_window", POST_WINDOW);
pub(super) const SAVE_IMAGE: Statement = asset!("save_image");
pub(super) const SAVE_MEMO: Statement = asset!("save_memo");
pub(super) static SETTLE_NOTICE: LazyLock<Statement> = LazyLock::new(|| {
    Template::asset(include_str!("queries/settle_notice.sql"))
        .with(
            "/* fragment:notice_revision */",
            &Template::asset(NOTICE_REVISION),
        )
        .fill(
            "/* fragment:current_change */",
            &Template::asset(CURRENT_CHANGE),
        )
});
pub(super) const SUMMARY: Statement = asset!("summary");
pub(super) static SYNC_WEEKLY_POSTS: LazyLock<Statement> =
    filled!("sync_weekly_posts", "post_window", POST_WINDOW);
pub(super) const UNREVIEWED_CANDIDATES: Statement = asset!("unreviewed_candidates");
pub(super) const UPDATE_WEEK: Statement = asset!("update_week");
pub(super) const UPSERT_COLLECTED_POSTER: Statement = asset!("upsert_collected_poster");
pub(super) const WEEK_COVERAGE: Statement = asset!("week_coverage");
pub(super) const WEEK_TERMS: Statement = asset!("week_terms");
pub(super) const WEEKLY_SOURCES: Statement = asset!("weekly_sources");

fn published(query: &'static str) -> Template {
    Template::asset(query)
        .with(
            "/* fragment:published_window */",
            &Template::asset(include_str!("queries/published_window.sql")),
        )
        .with(
            "/* fragment:published_order */",
            &Template::asset(include_str!("queries/published_order.sql")),
        )
}

fn card_rows(poster: &Template) -> Statement {
    Template::asset(include_str!("queries/card_rows.sql"))
        .with(
            "/* fragment:schedule_columns */",
            &Template::asset(SCHEDULE_COLUMNS),
        )
        .fill("/* fragment:card_poster */", poster)
}

pub(super) static PUBLISHED_POSTER: LazyLock<Statement> =
    LazyLock::new(|| published(PUBLISHED_POSTER_SQL).finish());
pub(super) static PUBLISHED_ROWS: LazyLock<Statement> =
    LazyLock::new(|| card_rows(&published(PUBLISHED_POSTER_SQL)));
pub(super) static NOTICE_ROWS: LazyLock<Statement> =
    LazyLock::new(|| card_rows(&Template::asset(NOTICE_POSTER)));
pub(super) static PUBLISHED_SCHEDULES: LazyLock<Statement> = LazyLock::new(|| {
    published(include_str!("queries/published_schedules.sql")).fill(
        "/* fragment:schedule_columns */",
        &Template::asset(SCHEDULE_COLUMNS),
    )
});
pub(super) static OTHER_PUBLISHED_SCHEDULES: LazyLock<Statement> = LazyLock::new(|| {
    Template::asset(include_str!("queries/other_published_schedules.sql")).fill(
        "/* fragment:schedule_columns */",
        &Template::asset(SCHEDULE_COLUMNS),
    )
});

pub(super) fn list_limit(limit: i64) -> i64 {
    limit.clamp(1, MAX_LIST_LIMIT)
}
