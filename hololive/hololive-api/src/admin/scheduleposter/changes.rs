mod collect;
mod decision;
mod items;
mod matching;
mod prompt;
mod streams;
mod translate;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use hololive_shared::failure::{Failure, render};
use time::{Date, OffsetDateTime};

use super::config::Target;
use super::dates::posted_date;
use super::metrics::CycleResult;
use super::service::{LOOKBACK, PURGE_BATCH, RETENTION, Shared, ago};
use crate::scheduleposter::{Post, PostStatus, PublishedSchedule};
use collect::CollectMark;
use matching::{MatchEntry, MatchKey};
use streams::GuestMention;

const STAGE_CHANGE_DECISION: &str = "change_decision";
const STAGE_CHANGE_MATCH: &str = "change_match";
const STAGE_CHANGE_TRANSLATE: &str = "change_translate";
const CHANGE_BATCH: i64 = 20;
const CHANGE_POST_BUDGET: Duration = Duration::from_mins(10);
const CHANGE_GIVE_UP_AFTER: Duration = Duration::from_hours(6);
const PAUSE_COLLECT: &str = "collect";
const PAUSE_DECISION: &str = "decision";
const PAUSE_MATCH: &str = "match";
const REASON_UNAVAILABLE: &str = "unavailable";
const REASON_BLOCKED: &str = "blocked";
const REASON_BAD_ANSWER: &str = "bad_answer";
const REASON_INVALID_CHANGES: &str = "invalid_changes";
const QUOTE_HEAD: &str = "\n\nQuoted post by ";
const ENTRY_HEAD: &str = "Official schedule entry (this streamer is ";

#[derive(Debug, thiserror::Error)]
pub(super) enum ChangeError {
    #[error("schedule poster change detection service failed")]
    ServiceFailed(#[source] Failure),
    #[error("schedule poster change outcome is unknown")]
    OutcomeUnknown(#[source] Failure),
    #[error("schedule poster post failed: {reason}")]
    Fault {
        reason: &'static str,
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },
    #[error(transparent)]
    Failed(Failure),
}

impl ChangeError {
    fn fault(reason: &'static str, source: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Fault {
            reason,
            source: Some(Box::new(source)),
        }
    }

    fn failed(
        message: &'static str,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::Failed(Failure::wrap(message, source))
    }

    const fn model_stage(&self) -> bool {
        matches!(self, Self::ServiceFailed(_) | Self::OutcomeUnknown(_))
    }
}

struct Stopped {
    stage: Option<&'static str>,
    error: ChangeError,
}

impl Stopped {
    fn model(stage: &'static str, error: ChangeError) -> Self {
        Self {
            stage: error.model_stage().then_some(stage),
            error,
        }
    }

    fn store(message: &'static str, source: crate::scheduleposter::Error) -> Self {
        Self {
            stage: None,
            error: ChangeError::failed(message, source),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct JudgeKey {
    channel_id: String,
    post_id: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PostOutcome {
    Next,
    Match,
    Stop,
}

#[derive(Default)]
pub(super) struct ChangesLoop {
    collected: HashMap<String, CollectMark>,
    incomplete: bool,
    collection_attempted: bool,
    judging: HashMap<JudgeKey, OffsetDateTime>,
    matches: HashMap<MatchKey, MatchEntry>,
    mentions: HashMap<String, HashMap<i64, Post>>,
    staged: HashMap<JudgeKey, Vec<GuestMention>>,
}

#[derive(Clone, Copy)]
struct Scope<'a> {
    target: &'a Target,
    today: Date,
}

struct PostBatch {
    schedule: PublishedSchedule,
    pending: VecDeque<Post>,
    complete: bool,
}

struct Work<'a> {
    case: &'a Case<'a>,
    members: &'a [hololive_shared::member::Member],
    deadline: tokio::time::Instant,
}

struct Case<'a> {
    target: &'a Target,
    schedule: &'a PublishedSchedule,
    post: &'a Post,
}

pub(super) fn own_words(body: &str) -> &str {
    let quoted = body.find(QUOTE_HEAD).map_or(body, |index| &body[..index]);
    quoted
        .match_indices(ENTRY_HEAD)
        .find(|(index, _)| quoted[..*index].ends_with("\n\n"))
        .map_or(quoted, |(index, _)| &quoted[..index - 2])
}

fn posted_after(post: &Post, than: &Post) -> bool {
    (post.posted_at, post.id) > (than.posted_at, than.id)
}

impl Shared {
    pub(super) async fn detect_changes(&self, state: &mut ChangesLoop) -> Result<(), Failure> {
        let now = self.now();
        state.incomplete = false;
        state.collection_attempted = false;
        state.drop_mentions_before(ago(now, LOOKBACK));
        let (mut errors, paused) = self.detect_targets(state, posted_date(now)).await;
        if let Err(error) = self
            .store
            .purge_posts(ago(now, RETENTION), PURGE_BATCH)
            .await
        {
            errors.push(Failure::wrap("purge schedule poster posts", error));
        }
        let result = match (paused, errors.is_empty()) {
            (true, _) => CycleResult::Paused,
            (false, true) => CycleResult::Completed,
            (false, false) => CycleResult::StoreError,
        };
        self.metrics.cycle(result);
        if result == CycleResult::Completed {
            let completed = self.now().unix_timestamp();
            self.metrics.completed_at(completed);
            if state.collection_attempted && !state.incomplete {
                self.metrics.collection_completed_at(completed);
            }
        }
        Failure::join(errors).map_or(Ok(()), Err)
    }

    async fn detect_targets(&self, state: &mut ChangesLoop, today: Date) -> (Vec<Failure>, bool) {
        let mut errors = Vec::new();
        for target in &self.config.targets {
            let Err(stopped) = self.detect_target(state, Scope { target, today }).await else {
                continue;
            };
            let Some(paused_stage) = stopped.stage else {
                errors.push(Failure::wrap(
                    format!("detect changes for {}", target.channel_id),
                    stopped.error,
                ));
                continue;
            };
            tracing::warn!(stage = paused_stage, channel_id = target.channel_id, error = %render(&stopped.error), "Schedule poster change detection paused");
            if matches!(stopped.error, ChangeError::ServiceFailed(_)) {
                return (errors, true);
            }
        }
        (errors, false)
    }

    async fn detect_target(
        &self,
        state: &mut ChangesLoop,
        scope: Scope<'_>,
    ) -> Result<(), Stopped> {
        let target = scope.target;
        let schedule = self
            .store
            .published_rows(&target.channel_id, scope.today)
            .await
            .map_err(|e| Stopped::store("load published schedule rows for changes", e))?;
        let Some(schedule) = schedule else {
            return Ok(());
        };
        if schedule.rows.iter().any(|row| !row.source_zone.is_empty()) {
            tracing::info!(
                channel_id = target.channel_id,
                reason = "unsupported_zone",
                "Schedule poster change detection skipped"
            );
            return Ok(());
        }
        state.collection_attempted = true;
        let complete = self.store_posts(state, target, &schedule).await?;
        state.incomplete |= !complete;
        let pending = self
            .pending_change_posts(&schedule, complete)
            .await
            .map_err(|e| Stopped::store("load pending schedule poster posts", e))?;
        state.judging.retain(|key, _| {
            key.channel_id != target.channel_id
                || pending
                    .iter()
                    .any(|post| post.id == key.post_id && post.status == PostStatus::Unjudged)
        });
        state.matches.retain(|key, _| {
            key.channel_id != target.channel_id
                || pending.iter().any(|post| {
                    post.status != PostStatus::Unjudged
                        && MatchKey::new(target, &schedule, post) == *key
                })
        });
        let batch = PostBatch {
            schedule,
            pending: pending.into(),
            complete,
        };
        self.process_posts(state, scope, batch).await
    }

    async fn pending_change_posts(
        &self,
        schedule: &PublishedSchedule,
        complete: bool,
    ) -> Result<Vec<Post>, crate::scheduleposter::Error> {
        if complete {
            self.store.pending_posts(schedule, CHANGE_BATCH).await
        } else {
            self.store
                .pending_official_posts(schedule, CHANGE_BATCH)
                .await
        }
    }

    async fn process_posts(
        &self,
        state: &mut ChangesLoop,
        scope: Scope<'_>,
        mut batch: PostBatch,
    ) -> Result<(), Stopped> {
        let target = scope.target;
        for _ in 0..CHANGE_BATCH {
            let Some(mut post) = batch.pending.pop_front() else {
                break;
            };
            let outcome = self
                .prepare_post(state, (target, &batch.schedule), &mut post)
                .await
                .map_err(|e| Stopped::model(PAUSE_DECISION, e))?;
            match outcome {
                PostOutcome::Stop => return Ok(()),
                PostOutcome::Next => continue,
                PostOutcome::Match if batch.schedule.rows_pending => continue,
                PostOutcome::Match => {}
            }
            let Some(current) = self.current_schedule(scope, &batch.schedule).await? else {
                return Ok(());
            };
            batch.schedule = current;
            let case = Case {
                target,
                schedule: &batch.schedule,
                post: &post,
            };
            let (recorded, applied) = self
                .match_one(state, &case)
                .await
                .map_err(|e| Stopped::model(PAUSE_MATCH, e))?;
            if !recorded {
                return Ok(());
            }
            if applied {
                let reloaded = self
                    .pending_change_posts(&batch.schedule, batch.complete)
                    .await
                    .map_err(|e| Stopped::store("reload pending schedule poster posts", e))?;
                batch.pending = reloaded
                    .into_iter()
                    .filter(|next| posted_after(next, &post))
                    .collect();
            }
        }
        Ok(())
    }

    async fn current_schedule(
        &self,
        scope: Scope<'_>,
        schedule: &PublishedSchedule,
    ) -> Result<Option<PublishedSchedule>, Stopped> {
        let current = self
            .store
            .published_rows(&scope.target.channel_id, scope.today)
            .await
            .map_err(|e| Stopped::store("reload published schedule rows for changes", e))?;
        Ok(current.filter(|current| {
            current.poster_id == schedule.poster_id
                && current.extracted_at == schedule.extracted_at
                && !current.rows_pending
        }))
    }

    fn closing_reason(
        &self,
        error: &ChangeError,
        deadline: OffsetDateTime,
    ) -> Option<&'static str> {
        match error {
            ChangeError::Fault { reason, .. } => Some(reason),
            ChangeError::ServiceFailed(_) => None,
            _ if self.now() < deadline => None,
            _ => Some(REASON_UNAVAILABLE),
        }
    }
}

fn log_post_failure(
    case: &Case<'_>,
    status: PostStatus,
    reason: &str,
    error: &(dyn std::error::Error + 'static),
) {
    tracing::warn!(
        post_id = case.post.id,
        poster_id = case.schedule.poster_id,
        status = status.as_str(),
        reason,
        error = %render(error),
        "Schedule poster post failed"
    );
}

fn give_up_at(at: OffsetDateTime) -> OffsetDateTime {
    at + time::Duration::try_from(CHANGE_GIVE_UP_AFTER).unwrap_or(time::Duration::ZERO)
}
