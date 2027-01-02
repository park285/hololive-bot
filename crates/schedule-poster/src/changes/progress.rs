use super::super::config::Target;
use hololive_api_shared::scheduleposter::{Change, MatchResult, Post, PublishedSchedule};
use time::OffsetDateTime;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Report {
    pub translated: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct MatchKey {
    pub channel_id: String,
    pub(super) post_id: i64,
    poster_id: i64,
    rows_at: i128,
}

impl MatchKey {
    pub(super) fn new(target: &Target, schedule: &PublishedSchedule, post: &Post) -> Self {
        Self {
            channel_id: target.channel_id.clone(),
            post_id: post.id,
            poster_id: schedule.poster_id,
            rows_at: schedule.extracted_at.unix_timestamp_nanos(),
        }
    }

    pub(super) fn covers_rows(&self, schedule: &PublishedSchedule) -> bool {
        (self.poster_id, self.rows_at)
            == (
                schedule.poster_id,
                schedule.extracted_at.unix_timestamp_nanos(),
            )
    }
}

#[derive(Clone, Debug, Default)]
pub(super) enum MatchDone {
    #[default]
    Unjudged,
    Judged {
        prior: Vec<Change>,
        changes: Vec<Change>,
    },
    Ready {
        prior: Vec<Change>,
        result: MatchResult,
        report: Report,
    },
}

#[derive(Debug)]
pub(super) enum PosterReading {
    NotThisWeek,
    Block(String),
}

#[derive(Debug, Default)]
pub(super) struct MatchEntry {
    pub(super) first_tried: Option<OffsetDateTime>,
    pub(super) done: MatchDone,
    pub(super) poster: Option<PosterReading>,
}
