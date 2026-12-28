mod collect;
mod decision;
mod items;
mod matching;
mod prompt;
mod streams;
mod translate;
mod weekly;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use hololive_api_shared::scheduleposter::{
    Post, PostSources, PostStatus, PublishedSchedule, WEEKLY_POST_MIN, WeeklyPost, XPosts,
};
use hololive_shared::failure::{Failure, render};
use time::{Date, OffsetDateTime};

use super::config::Target;
use super::dates::posted_date;
use super::metrics::{CycleResult, TimelineTask};
use super::service::{LOOKBACK, PURGE_BATCH, RETENTION, Shared, ago};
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
pub enum ChangeError {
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

    fn store(message: &'static str, source: hololive_api_shared::scheduleposter::Error) -> Self {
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
pub struct ChangesLoop {
    collected: HashMap<String, CollectMark>,
    incomplete: HashSet<String>,
    recollect: HashSet<String>,
    budgets: Budgets,
    collection_attempted: bool,
    judging: HashMap<JudgeKey, OffsetDateTime>,
    matches: HashMap<MatchKey, MatchEntry>,
    mentions: HashMap<String, HashMap<i64, Post>>,
    staged: HashMap<JudgeKey, Vec<GuestMention>>,
}

impl ChangesLoop {
    pub(super) fn awaits_recollection(&self) -> bool {
        !self.recollect.is_empty()
    }

    fn cover(&mut self, account: &str, coverage: &Coverage) {
        let Coverage::Partial { transient, .. } = coverage else {
            self.incomplete.remove(account);
            return;
        };
        self.incomplete.insert(account.to_owned());
        if *transient {
            self.recollect.insert(account.to_owned());
        }
    }

    fn evict(&mut self, target: &Target, view: &PendingView<'_>) {
        self.judging.retain(|key, _| {
            key.channel_id != target.channel_id
                || view.keeps(key.post_id, |post| post.status == PostStatus::Unjudged)
        });
        self.matches.retain(|key, _| {
            key.channel_id != target.channel_id
                || key.covers_rows(view.schedule)
                    && view.keeps(key.post_id, |post| post.status != PostStatus::Unjudged)
        });
    }
}

struct PendingView<'a> {
    schedule: &'a PublishedSchedule,
    posts: &'a [Post],
    sources: PostSources<'a>,
    limit: i64,
}

impl PendingView<'_> {
    fn keeps(&self, post_id: i64, waiting: impl FnOnce(&Post) -> bool) -> bool {
        self.posts
            .iter()
            .find(|post| post.id == post_id)
            .map_or_else(|| self.may_omit(post_id), waiting)
    }

    fn may_omit(&self, post_id: i64) -> bool {
        let included = if post_id >= WEEKLY_POST_MIN {
            self.sources.include_weekly
        } else {
            match self.sources.x {
                XPosts::All => true,
                XPosts::JudgedOr(ids) => ids.contains(&post_id),
            }
        };
        !included || i64::try_from(self.posts.len()).is_ok_and(|shown| shown >= self.limit)
    }
}

#[derive(Clone, Copy)]
struct Scope<'a> {
    target: &'a Target,
    today: Date,
    task: TimelineTask,
    weekly: Option<&'a [WeeklyPost]>,
}

impl<'a> Scope<'a> {
    fn invitation(self, post: &Post) -> Option<&'a WeeklyPost> {
        self.weekly?
            .iter()
            .find(|entry| entry.id == post.id && entry.body == post.body)
    }
}

enum Coverage {
    Complete,
    Partial { media: Vec<i64>, transient: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Progress {
    Finished,
    Held,
    Stopped,
}

struct Budget {
    remaining: i64,
    coverage: Coverage,
    held: bool,
}

impl Budget {
    fn sources(&self, scope: Scope<'_>) -> PostSources<'_> {
        PostSources {
            x: match &self.coverage {
                Coverage::Complete => XPosts::All,
                Coverage::Partial { media, .. } => XPosts::JudgedOr(media),
            },
            include_weekly: scope.weekly.is_some(),
        }
    }
}

struct PostBatch<'a> {
    schedule: PublishedSchedule,
    pending: VecDeque<Post>,
    budget: &'a mut Budget,
}

struct PendingPost<'a> {
    post: Post,
    invitation: Option<&'a WeeklyPost>,
}

impl PostBatch<'_> {
    fn next_post<'a>(&mut self, scope: Scope<'a>, now: OffsetDateTime) -> Option<PendingPost<'a>> {
        while self.budget.remaining > 0 {
            let post = self.pending.pop_front()?;
            self.budget.remaining -= 1;
            let invitation = scope.invitation(&post);
            if !weekly::is_invitation(&post) || invitation.is_some_and(|post| post.starts_at > now)
            {
                return Some(PendingPost { post, invitation });
            }
        }
        None
    }
}

type Budgets = HashMap<(i64, OffsetDateTime), Budget>;

#[derive(Default)]
struct Cycle {
    budgets: Budgets,
    errors: Vec<Failure>,
    advanced: bool,
    paused: bool,
}

impl Cycle {
    const fn can_link(&self) -> bool {
        !self.paused && self.errors.is_empty() && self.advanced
    }

    fn stopped(&mut self, target: &Target, stopped: Stopped) {
        let Some(stage) = stopped.stage else {
            self.errors.push(Failure::wrap(
                format!("detect changes for {}", target.channel_id),
                stopped.error,
            ));
            return;
        };
        tracing::warn!(stage, channel_id = target.channel_id, error = %render(&stopped.error), "Schedule poster change detection paused");
        self.paused = matches!(stopped.error, ChangeError::ServiceFailed(_));
    }
}

struct Work<'a> {
    case: &'a Case<'a>,
    members: &'a [hololive_store::member::Member],
    deadline: tokio::time::Instant,
}

struct Case<'a> {
    target: &'a Target,
    schedule: &'a PublishedSchedule,
    post: &'a Post,
}

pub fn own_words(body: &str) -> &str {
    let quoted = body.find(QUOTE_HEAD).map_or(body, |index| &body[..index]);
    quoted
        .match_indices(ENTRY_HEAD)
        .find(|(index, _)| quoted[..*index].ends_with("\n\n"))
        .map_or(quoted, |(index, _)| &quoted[..index - 2])
}

fn posted_after(post: &Post, than: &Post) -> bool {
    (post.posted_at, post.id) > (than.posted_at, than.id)
}

fn supports_changes((target, schedule): &(&Target, PublishedSchedule)) -> bool {
    if schedule.rows.iter().all(|row| row.source_zone.is_empty()) {
        return true;
    }
    tracing::info!(
        channel_id = target.channel_id,
        reason = "unsupported_zone",
        "Schedule poster change detection skipped"
    );
    false
}

impl Shared {
    pub(super) async fn detect_changes(&self, state: &mut ChangesLoop) -> Result<(), Failure> {
        let now = self.now();
        state.incomplete.clear();
        state.recollect.clear();
        state.budgets.clear();
        state.collection_attempted = false;
        state.drop_mentions_before(ago(now, LOOKBACK));
        let (mut errors, paused) = self
            .detect_targets(state, posted_date(now), TimelineTask::Changes)
            .await;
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
        state.collection_attempted &= result == CycleResult::Completed;
        if result == CycleResult::Completed {
            self.metrics.completed_at(self.now().unix_timestamp());
            self.report_collection(state);
        }
        Failure::join(errors).map_or(Ok(()), Err)
    }

    pub(super) async fn recollect_changes(&self, state: &mut ChangesLoop) -> Result<(), Failure> {
        let (errors, paused) = self
            .detect_targets(state, posted_date(self.now()), TimelineTask::Recollect)
            .await;
        state.collection_attempted &= !paused && errors.is_empty();
        self.report_collection(state);
        Failure::join(errors).map_or(Ok(()), Err)
    }

    fn report_collection(&self, state: &ChangesLoop) {
        if state.collection_attempted && state.incomplete.is_empty() {
            self.metrics
                .collection_completed_at(self.now().unix_timestamp());
        }
    }

    async fn detect_targets(
        &self,
        state: &mut ChangesLoop,
        today: Date,
        task: TimelineTask,
    ) -> (Vec<Failure>, bool) {
        let recollecting = task == TimelineTask::Recollect;
        let accounts = std::mem::take(&mut state.recollect);
        let mut cycle = Cycle {
            budgets: std::mem::take(&mut state.budgets),
            ..Cycle::default()
        };
        let schedules = self.load_schedules(today, &mut cycle.errors).await;
        for (target, schedule) in schedules
            .into_iter()
            .filter(|(target, _)| !recollecting || accounts.contains(&target.x_user_id))
            .filter(supports_changes)
        {
            let scope = Scope {
                target,
                today,
                task,
                weekly: None,
            };
            let key = (schedule.poster_id, schedule.extracted_at);
            let mut budget = Budget {
                remaining: CHANGE_BATCH,
                coverage: Coverage::Partial {
                    media: Vec::new(),
                    transient: false,
                },
                held: false,
            };
            let outcome = Box::pin(self.detect_target(state, scope, schedule, &mut budget)).await;
            if !recollecting || matches!(budget.coverage, Coverage::Complete) {
                cycle.budgets.remove(&key);
            }
            match outcome {
                Ok(Progress::Stopped) => {}
                Ok(progress) => {
                    budget.held = progress == Progress::Held;
                    cycle.budgets.insert(key, budget);
                    cycle.advanced = true;
                }
                Err(stopped) => cycle.stopped(target, stopped),
            }
            if cycle.paused {
                break;
            }
        }
        if cycle.can_link() {
            self.link_schedules(state, &mut cycle, today).await;
        }
        if cycle.paused {
            state.recollect.clear();
        }
        state.budgets = cycle.budgets;
        (cycle.errors, cycle.paused)
    }

    async fn link_schedules(&self, state: &mut ChangesLoop, cycle: &mut Cycle, today: Date) {
        let schedules = self.load_schedules(today, &mut cycle.errors).await;
        if !cycle.errors.is_empty() {
            return;
        }
        let key = |schedule: &PublishedSchedule| (schedule.poster_id, schedule.extracted_at);
        let ready = |schedule: &PublishedSchedule| {
            let budget = cycle.budgets.get(&key(schedule));
            !schedule.rows_pending && budget.is_some_and(|budget| !budget.held)
        };
        let invitations = match self.weekly_invitations(&schedules, ready).await {
            Ok(links) => links,
            Err(error) => {
                cycle.errors.push(error);
                return;
            }
        };
        let withheld = schedules.iter().any(|(target, schedule)| {
            cycle.budgets.contains_key(&key(schedule))
                && !invitations.contains_key(&target.channel_id)
        });
        let printed = |schedule: &PublishedSchedule| withheld && !schedule.rows_pending;
        let linked = match self.weekly_invitations(&schedules, printed).await {
            Ok(links) => links,
            Err(error) => {
                cycle.errors.push(error);
                return;
            }
        };
        for (target, schedule) in schedules {
            let Some(budget) = cycle.budgets.get_mut(&key(&schedule)) else {
                continue;
            };
            let current = invitations.get(&target.channel_id);
            let Some(weekly) = current.or_else(|| linked.get(&target.channel_id)) else {
                continue;
            };
            if current.is_some()
                && let Err(error) = self
                    .store
                    .sync_weekly_posts(&schedule, self.now(), weekly)
                    .await
            {
                cycle.stopped(target, Stopped::store("synchronize weekly collabs", error));
                continue;
            }
            if budget.remaining == 0 {
                continue;
            }
            let scope = Scope {
                target,
                today,
                task: TimelineTask::Changes,
                weekly: Some(weekly),
            };
            if let Err(stopped) = Box::pin(self.detect_target(state, scope, schedule, budget)).await
            {
                cycle.stopped(target, stopped);
            }
            if cycle.paused {
                break;
            }
        }
    }

    async fn load_schedules<'a>(
        &'a self,
        today: Date,
        errors: &mut Vec<Failure>,
    ) -> Vec<(&'a Target, PublishedSchedule)> {
        let targets = &self.config.targets;
        let channels: Vec<_> = targets
            .iter()
            .map(|target| target.channel_id.as_str())
            .collect();
        match self.store.published_schedules(&channels, today).await {
            Ok(schedules) => {
                return targets
                    .iter()
                    .zip(schedules)
                    .filter_map(|(target, schedule)| Some((target, schedule?)))
                    .collect();
            }
            Err(
                hololive_api_shared::scheduleposter::Error::Corrupt { .. }
                | hololive_api_shared::scheduleposter::Error::InvalidWeek,
            ) if targets.len() > 1 => {}
            Err(error) => {
                errors.push(Failure::wrap("load published schedule rows", error));
                return Vec::new();
            }
        }
        let mut schedules = Vec::new();
        for target in targets {
            match self.store.published_rows(&target.channel_id, today).await {
                Ok(Some(schedule)) => schedules.push((target, schedule)),
                Ok(None) => {}
                Err(error) => errors.push(Failure::wrap(
                    format!("load published schedule rows for {}", target.channel_id),
                    error,
                )),
            }
        }
        schedules
    }

    async fn detect_target(
        &self,
        state: &mut ChangesLoop,
        scope: Scope<'_>,
        schedule: PublishedSchedule,
        budget: &mut Budget,
    ) -> Result<Progress, Stopped> {
        let target = scope.target;
        if scope.weekly.is_none() {
            state.collection_attempted |= scope.task == TimelineTask::Changes;
            budget.coverage = self.store_posts(state, scope, &schedule).await?;
            state.cover(&target.x_user_id, &budget.coverage);
            if scope.task == TimelineTask::Recollect
                && matches!(budget.coverage, Coverage::Partial { .. })
            {
                return Ok(Progress::Stopped);
            }
        }
        let pending = self
            .pending_change_posts(&schedule, budget, scope)
            .await
            .map_err(|e| Stopped::store("load pending schedule poster posts", e))?;
        state.evict(
            target,
            &PendingView {
                schedule: &schedule,
                posts: &pending,
                sources: budget.sources(scope),
                limit: budget.remaining,
            },
        );
        let batch = PostBatch {
            schedule,
            pending: pending.into(),
            budget,
        };
        self.process_posts(state, scope, batch).await
    }

    async fn pending_change_posts(
        &self,
        schedule: &PublishedSchedule,
        budget: &Budget,
        scope: Scope<'_>,
    ) -> Result<Vec<Post>, hololive_api_shared::scheduleposter::Error> {
        self.store
            .pending_posts_filtered(schedule, budget.remaining, budget.sources(scope))
            .await
    }

    async fn process_posts(
        &self,
        state: &mut ChangesLoop,
        scope: Scope<'_>,
        mut batch: PostBatch<'_>,
    ) -> Result<Progress, Stopped> {
        let target = scope.target;
        while let Some(PendingPost {
            mut post,
            invitation,
        }) = batch.next_post(scope, self.now())
        {
            let outcome = self
                .prepare_post(state, target, &batch.schedule, &mut post)
                .await
                .map_err(|e| Stopped::model(PAUSE_DECISION, e))?;
            match outcome {
                PostOutcome::Stop => return Ok(Progress::Stopped),
                PostOutcome::Next => continue,
                PostOutcome::Match if batch.schedule.rows_pending => continue,
                PostOutcome::Match => {}
            }
            let Some(current) = self.current_schedule(scope, &batch.schedule).await? else {
                return Ok(Progress::Stopped);
            };
            batch.schedule = current;
            let case = Case {
                target,
                schedule: &batch.schedule,
                post: &post,
            };
            let (recorded, applied) = self
                .match_one(state, &case, invitation)
                .await
                .map_err(|e| Stopped::model(PAUSE_MATCH, e))?;
            if !recorded {
                return Ok(Progress::Stopped);
            }
            if applied && batch.budget.remaining > 0 {
                self.reload_later_posts(&mut batch, scope, &post).await?;
            }
        }
        self.batch_progress(scope, &batch).await
    }

    async fn reload_later_posts(
        &self,
        batch: &mut PostBatch<'_>,
        scope: Scope<'_>,
        post: &Post,
    ) -> Result<(), Stopped> {
        let reloaded = self
            .pending_change_posts(&batch.schedule, batch.budget, scope)
            .await
            .map_err(|e| Stopped::store("reload pending schedule poster posts", e))?;
        batch.pending = reloaded
            .into_iter()
            .filter(|next| posted_after(next, post))
            .collect();
        Ok(())
    }

    async fn batch_progress(
        &self,
        scope: Scope<'_>,
        batch: &PostBatch<'_>,
    ) -> Result<Progress, Stopped> {
        let complete = matches!(batch.budget.coverage, Coverage::Complete);
        if scope.weekly.is_some() || (complete && batch.budget.remaining > 0) {
            return Ok(Progress::Finished);
        }
        let sources = PostSources {
            x: XPosts::All,
            include_weekly: false,
        };
        let pending = self
            .store
            .pending_posts_filtered(&batch.schedule, 1, sources)
            .await
            .map_err(|e| Stopped::store("check outstanding schedule poster posts", e))?;
        Ok(if pending.is_empty() {
            Progress::Finished
        } else {
            Progress::Held
        })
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
        status = status.into_str(),
        reason,
        error = %render(error),
        "Schedule poster post failed"
    );
}

fn give_up_at(at: OffsetDateTime) -> OffsetDateTime {
    at + time::Duration::try_from(CHANGE_GIVE_UP_AFTER).unwrap_or(time::Duration::ZERO)
}
