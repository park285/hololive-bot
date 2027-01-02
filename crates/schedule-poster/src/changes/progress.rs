use super::super::config::Target;
use super::super::extracted::{DetailKind, MatchItem};
use hololive_api_shared::scheduleposter::{Change, MatchResult, Post, PublishedSchedule};
use time::OffsetDateTime;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ChangeHint {
    pub detail_kind: Option<DetailKind>,
    pub has_replaces: bool,
}

impl ChangeHint {
    pub(super) fn from_candidate(detail_kind: Option<DetailKind>, item: &MatchItem) -> Self {
        Self {
            detail_kind,
            has_replaces: !item.replaces.trim().is_empty(),
        }
    }

    pub(super) const fn preserves_title(self) -> bool {
        !self.has_replaces
            && matches!(
                self.detail_kind,
                Some(
                    DetailKind::Participants
                        | DetailKind::Venue
                        | DetailKind::AccessOrPlatform
                        | DetailKind::RemarkOnly
                )
            )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct JudgedChange {
    pub change: Change,
    pub hint: ChangeHint,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct JudgedChanges {
    pub items: Vec<JudgedChange>,
}

#[cfg(test)]
impl JudgedChanges {
    pub(super) fn into_changes(self) -> Vec<Change> {
        self.items.into_iter().map(|entry| entry.change).collect()
    }
}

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
        items: Vec<JudgedChange>,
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
