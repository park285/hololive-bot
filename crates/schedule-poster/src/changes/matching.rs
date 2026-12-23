use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};

use hololive_api_shared::scheduleposter::{
    Change, MatchResult, Post, PostStatus, PublishedSchedule, Row, apply_changes, validate_changes,
};
use hololive_shared::failure::Failure;
use time::OffsetDateTime;
use tokio::time::Instant;

use super::super::config::Target;
use super::super::extracted::MatchItem;
use super::super::models::StageError;
use super::super::retry::{self, Hooks};
use super::super::rows::{log_usage, retry_warning};
use super::super::service::Shared;
use super::collect::split_post_photo;
use super::items::{Judged, judge_items};
use super::prompt::{build_match_prompt, match_rows};
use super::translate::Report;
use super::{
    CHANGE_POST_BUDGET, Case, ChangeError, ChangesLoop, REASON_BAD_ANSWER, REASON_BLOCKED,
    REASON_INVALID_CHANGES, STAGE_CHANGE_MATCH, Work, give_up_at, log_post_failure,
};

const PHOTO_EXTRA: std::time::Duration = std::time::Duration::from_mins(2);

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

impl MatchDone {
    const fn matched(prior: Vec<Change>, changes: Vec<Change>, report: Report) -> Self {
        Self::Ready {
            prior,
            result: MatchResult {
                status: PostStatus::Matched,
                reason: String::new(),
                changes,
            },
            report,
        }
    }

    fn resolved(&self, rows: &[Row]) -> Option<(MatchResult, Report)> {
        let Self::Ready {
            prior,
            result,
            report,
        } = self
        else {
            return None;
        };
        let mut result = result.clone();
        result.resolve_content_changes(rows, prior);
        Some((result, *report))
    }

    fn prior(&self) -> Option<&[Change]> {
        match self {
            Self::Unjudged => None,
            Self::Judged { prior, .. } | Self::Ready { prior, .. } => Some(prior),
        }
    }
}

#[derive(Debug)]
pub(super) enum PosterReading {
    NotThisWeek,
    Block(String),
}

#[derive(Debug, Default)]
pub(super) struct MatchEntry {
    first_tried: Option<OffsetDateTime>,
    done: MatchDone,
    poster: Option<PosterReading>,
}

impl MatchEntry {
    fn prepare(
        &mut self,
        case: &Case<'_>,
        prior: &[Change],
        now: OffsetDateTime,
    ) -> OffsetDateTime {
        if self
            .done
            .prior()
            .is_some_and(|kept| !same_prior(kept, prior))
        {
            self.done = MatchDone::Unjudged;
        }
        let first_tried = *self.first_tried.get_or_insert(now);
        give_up_at(
            case.post
                .created_at
                .max(case.schedule.extracted_at)
                .max(first_tried),
        )
    }
}

pub(super) fn prior_changes(changes: &[Change], post: &Post) -> Vec<Change> {
    changes
        .iter()
        .filter(|change| {
            let posted = change.posted_at.unwrap_or(OffsetDateTime::UNIX_EPOCH);
            (posted, change.post_id) < (post.posted_at, post.id)
        })
        .cloned()
        .collect()
}

fn without_recorded(change: &Change) -> Change {
    let mut change = change.clone();
    change.recorded_at = None;
    change
}

pub(super) fn same_prior(kept: &[Change], prior: &[Change]) -> bool {
    kept.len() == prior.len()
        && kept
            .iter()
            .zip(prior)
            .all(|(a, b)| without_recorded(a) == without_recorded(b))
}

impl Shared {
    pub(super) async fn match_one(
        &self,
        state: &mut ChangesLoop,
        case: &Case<'_>,
        invitation: Option<&hololive_api_shared::scheduleposter::WeeklyPost>,
    ) -> Result<(bool, bool), ChangeError> {
        let prior = prior_changes(&case.schedule.changes, case.post);
        let key = MatchKey::new(case.target, case.schedule, case.post);
        let mut entry = state.matches.remove(&key).unwrap_or_default();
        let deadline = entry.prepare(case, &prior, self.now());
        if let Some(invitation) = invitation {
            let changes = super::weekly::match_changes(case, &prior, invitation);
            entry.done = MatchDone::matched(prior, changes, Report::default());
        } else if !matches!(entry.done, MatchDone::Ready { .. }) {
            match self
                .compute_match(case, (prior, deadline), &mut entry)
                .await
            {
                Ok(done) => entry.done = done,
                Err(error) => {
                    state.matches.insert(key, entry);
                    return Err(error);
                }
            }
        }
        let Some((result, report)) = entry.done.resolved(&case.schedule.rows) else {
            state.matches.insert(key, entry);
            return Ok((false, false));
        };
        match self.record_match(case, result, deadline).await {
            Ok(outcome) => {
                if outcome.1.status == PostStatus::Matched {
                    log_matched(case, outcome.0, &outcome.1.changes, report);
                }
                let applied =
                    outcome.0 && outcome.1.changes.iter().any(|change| change.kind.applied());
                Ok((outcome.0, applied))
            }
            Err(error) => {
                state.matches.insert(key, entry);
                Err(error)
            }
        }
    }

    async fn record_match(
        &self,
        case: &Case<'_>,
        mut result: MatchResult,
        deadline: OffsetDateTime,
    ) -> Result<(bool, MatchResult), ChangeError> {
        let mut recorded = self
            .store
            .record_match(case.schedule, case.post, &result)
            .await;
        if let Err(error) = &recorded
            && result.status == PostStatus::Matched
            && self.now() >= deadline
        {
            log_post_failure(
                case,
                PostStatus::MatchFailed,
                super::REASON_UNAVAILABLE,
                error,
            );
            result = MatchResult {
                status: PostStatus::MatchFailed,
                reason: super::REASON_UNAVAILABLE.to_owned(),
                changes: Vec::new(),
            };
            recorded = self
                .store
                .record_match(case.schedule, case.post, &result)
                .await;
        }
        let recorded =
            recorded.map_err(|e| ChangeError::failed("record schedule poster post match", e))?;
        if recorded {
            self.metrics.post(result.status);
        }
        Ok((recorded, result))
    }

    async fn compute_match(
        &self,
        case: &Case<'_>,
        (prior, deadline): (Vec<Change>, OffsetDateTime),
        entry: &mut MatchEntry,
    ) -> Result<MatchDone, ChangeError> {
        let roster = self.roster().map_err(|error| {
            ChangeError::failed("load members for schedule poster changes", error)
        })?;
        let post_deadline = Instant::now() + self.post_budget(case.post);
        let outcome = self
            .judge_and_finish(
                &Work {
                    case,
                    members: roster.members(),
                    deadline: post_deadline,
                },
                &prior,
                entry,
            )
            .await;
        let error = match outcome {
            Ok(finished) => return Ok(finished),
            Err(error) => error,
        };
        let Some(reason) = self.closing_reason(&error, deadline) else {
            return Err(error);
        };
        log_post_failure(case, PostStatus::MatchFailed, reason, &error);
        Ok(MatchDone::Ready {
            prior,
            result: MatchResult {
                status: PostStatus::MatchFailed,
                reason: reason.to_owned(),
                changes: Vec::new(),
            },
            report: Report::default(),
        })
    }

    fn post_budget(&self, post: &Post) -> std::time::Duration {
        if split_post_photo(&post.body).1.is_some() {
            CHANGE_POST_BUDGET.max(self.config.translation.rows.extract.timeout() + PHOTO_EXTRA)
        } else {
            CHANGE_POST_BUDGET
        }
    }

    async fn judge_and_finish(
        &self,
        work: &Work<'_>,
        prior: &[Change],
        MatchEntry { done, poster, .. }: &mut MatchEntry,
    ) -> Result<MatchDone, ChangeError> {
        if matches!(done, MatchDone::Unjudged) {
            let changes = self.judge_changes(work, prior, poster).await?;
            *done = MatchDone::Judged {
                prior: prior.to_vec(),
                changes,
            };
        }
        let MatchDone::Judged { prior, changes } = &*done else {
            return Ok(done.clone());
        };
        let (changes, report) = self.translate_changes(work, (prior, changes)).await?;
        validate_changes(&changes).map_err(|e| ChangeError::fault(REASON_INVALID_CHANGES, e))?;
        Ok(MatchDone::matched(prior.clone(), changes, report))
    }

    async fn judge_changes(
        &self,
        work: &Work<'_>,
        prior: &[Change],
        poster: &mut Option<PosterReading>,
    ) -> Result<Vec<Change>, ChangeError> {
        let (case, deadline) = (work.case, work.deadline);
        let (body, photo) = split_post_photo(&case.post.body);
        if let Some(photo) = photo
            && let Some(changes) = self
                .judge_weekly_poster(work, (&body, &photo), (prior, poster))
                .await?
        {
            return Ok(changes);
        }
        let mut text_post = case.post.clone();
        text_post.body = body;
        let schedule = case.schedule;
        let prompt = build_match_prompt(
            &text_post,
            schedule.week,
            &match_rows(&apply_changes(&schedule.rows, prior)),
        );
        let items = self
            .match_items(schedule.poster_id, &prompt, deadline)
            .await?;
        Ok(judge_items(
            &Judged {
                post: &text_post,
                week: (schedule.week.start(), schedule.week.end()),
                rows: &schedule.rows,
                prior,
            },
            &items,
        ))
    }

    pub(super) async fn match_items(
        &self,
        poster_id: i64,
        prompt: &str,
        deadline: Instant,
    ) -> Result<Vec<MatchItem>, ChangeError> {
        let (attempts, malformed) = (AtomicU32::new(0), AtomicU32::new(0));
        let hooks = Hooks {
            should_retry: |e: &StageError| !e.blocked() && !e.unreachable() && e.retryable(),
            on_retry: |attempt: u32, e: &StageError| {
                retry_warning(poster_id, STAGE_CHANGE_MATCH, attempt, e);
            },
        };
        let outcome = retry::retry(&self.retry, deadline, hooks, || async {
            let (items, spent) = self.models.match_post(prompt, deadline).await;
            log_usage(poster_id, STAGE_CHANGE_MATCH, &spent);
            attempts.fetch_add(1, Ordering::Relaxed);
            if items.as_ref().is_err_and(StageError::bad_answer) {
                malformed.fetch_add(1, Ordering::Relaxed);
            }
            items
        })
        .await;
        let error = match outcome {
            Ok(items) => return Ok(items),
            Err(error) => error,
        };
        let expired = Instant::now() >= deadline;
        Err(if expired {
            ChangeError::OutcomeUnknown(Failure::wrap("match post", error))
        } else if error.blocked() {
            ChangeError::fault(REASON_BLOCKED, error)
        } else if error.bad_answer()
            && malformed.load(Ordering::Relaxed) == attempts.load(Ordering::Relaxed)
        {
            ChangeError::fault(REASON_BAD_ANSWER, error)
        } else if error.service_failure() {
            ChangeError::ServiceFailed(Failure::wrap("match post", error))
        } else {
            ChangeError::OutcomeUnknown(Failure::wrap("match post", error))
        })
    }
}

fn log_matched(case: &Case<'_>, recorded: bool, changes: &[Change], report: Report) {
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
    for change in changes {
        *kinds.entry(change.kind.as_str()).or_default() += 1;
        if !change.reason.is_empty() {
            *reasons.entry(change.reason.as_str()).or_default() += 1;
        }
    }
    let warnings: usize = changes.iter().map(|change| change.warnings.len()).sum();
    let doubts = changes
        .iter()
        .filter(|change| !change.doubt_ko.is_empty())
        .count();
    tracing::info!(
        post_id = case.post.id,
        poster_id = case.schedule.poster_id,
        recorded,
        kinds.count = changes.len(),
        kinds = ?kinds,
        reasons.count = reasons.values().sum::<usize>(),
        reasons = ?reasons,
        translated = report.translated,
        warnings,
        doubts,
        "Schedule poster post matched"
    );
}
