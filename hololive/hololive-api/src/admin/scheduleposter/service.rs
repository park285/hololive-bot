use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use hololive_shared::failure::{Failure, render};
use hololive_shared::lifecycle::Supervisor;
use hololive_shared::member::Roster;
use regex::Regex;
use time::OffsetDateTime;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, Interval, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use super::changes::ChangesLoop;
use super::collected::CollectedBackoff;
use super::config::{Config, Target};
use super::judge::Judge;
use super::metrics::{CollectionResult, Metrics, XPage};
use super::models::Models;
use super::retry::{self, Hooks, Policy, TRANSLATION, X_TIMELINE};
use super::rows::RowsLoop;
use super::source::{
    FetchError, IMAGE_HOST, REQUEST_TIMEOUT, SourceError, Sources, Status, StatusPage,
    THUMBNAIL_HOST, https_host,
};
use super::vertex::{Vertex, base_url};
use crate::gemini::{self, adc::TokenSource};
use crate::scheduleposter::{
    Candidate, CommunityScan, Image, ReviewRequestReason, Store, ThumbnailCandidate,
};

#[cfg(test)]
mod tests;

pub(super) const MAX_TIMELINE_PAGES: usize = 20;
const MAX_TIMELINE_RETRIES_PER_ACCOUNT: u32 = 5;
pub(super) const LOOKBACK: Duration = Duration::from_hours(8 * 24);
pub(super) const RETENTION: Duration = Duration::from_hours(60 * 24);
pub(super) const PURGE_BATCH: i64 = 100;
const EXCERPT_RUNES: usize = 500;
const TRANSLATE_INTERVAL: Duration = Duration::from_mins(1);
const COLLECTED_INTERVAL: Duration = Duration::from_mins(1);
const INITIAL_COLLECT_WAIT: Duration = Duration::from_secs(30);
const INITIAL_TRANSLATE: Duration = Duration::from_secs(15);
const INITIAL_COLLECTED: Duration = Duration::from_secs(20);
const HAND_OVER_AFTER: Duration = Duration::from_hours(6);
pub(super) const POSTER_TEXT_EXPR: &str = "週間|今週|来週|スケジュール|schedule|weekly";

pub(super) static POSTER_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("(?i){POSTER_TEXT_EXPR}")).expect("poster text compiles"));

pub(super) enum PageEnd {
    Completed,
    MaxPages,
    CursorLoop,
    SourceError(SourceError),
}

impl PageEnd {
    pub(super) const fn result(&self) -> CollectionResult {
        match self {
            Self::Completed => CollectionResult::Completed,
            Self::MaxPages => CollectionResult::MaxPages,
            Self::CursorLoop => CollectionResult::CursorLoop,
            Self::SourceError(_) => CollectionResult::SourceError,
        }
    }

    fn into_error(self) -> Option<SourceError> {
        match self {
            Self::Completed => None,
            Self::MaxPages | Self::CursorLoop => {
                Some(SourceError::Incomplete(self.result().label()))
            }
            Self::SourceError(error) => Some(error),
        }
    }
}

pub type Clock = Arc<dyn Fn() -> OffsetDateTime + Send + Sync>;
pub type Members = watch::Receiver<Option<Arc<Roster>>>;

pub struct Deps {
    pub store: Store,
    pub http: reqwest::Client,
    pub tokens: Arc<TokenSource>,
    pub vertex_base_url: Option<String>,
    pub decisions: Option<gemini::Client>,
    pub members: Members,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum ImageError {
    #[error("load stored poster image")]
    Store(#[source] crate::scheduleposter::Error),
    #[error("poster image unavailable")]
    Unavailable(#[source] SourceError),
    #[error("poster image unavailable: it changed after it was collected")]
    Changed,
}

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("members are not loaded")]
pub struct MembersUnavailable;

pub(super) struct Shared {
    pub config: Config,
    pub store: Store,
    pub sources: Sources,
    pub models: Models,
    pub judge: Option<Judge>,
    pub members: Members,
    pub metrics: Arc<Metrics>,
    pub clock: Clock,
    pub retry: Policy,
    pub collected_backoff: Mutex<CollectedBackoff>,
}

impl Shared {
    pub(super) fn now(&self) -> OffsetDateTime {
        (self.clock)()
    }

    pub(super) fn roster(&self) -> Result<Arc<Roster>, MembersUnavailable> {
        self.members.borrow().clone().ok_or(MembersUnavailable)
    }

    pub(super) const fn detects_changes(&self) -> bool {
        self.judge.is_some() && self.config.change_poll_seconds > 0
    }

    pub(super) async fn poster_image(
        &self,
        id: i64,
        url: &str,
        collected_sha256: &str,
    ) -> Result<Image, ImageError> {
        if let Some(stored) = self.store.image(id).await.map_err(ImageError::Store)? {
            return Ok(stored);
        }
        let fetched = self
            .sources
            .image(url)
            .await
            .map_err(ImageError::Unavailable)?;
        if !collected_sha256.is_empty()
            && hololive_shared::youtube::hex(&hololive_shared::sha256::sha256(&fetched.data))
                != collected_sha256
        {
            return Err(ImageError::Changed);
        }
        self.store
            .save_image(id, &fetched)
            .await
            .map_err(ImageError::Store)?;
        Ok(fetched)
    }
}

#[derive(Clone, Debug)]
pub struct CollectTrigger(mpsc::Sender<()>);

impl CollectTrigger {
    pub fn request(&self) -> bool {
        let sent = self.0.try_send(()).is_ok();
        if sent {
            tracing::info!("Schedule poster collection requested");
        }
        sent
    }
}

pub struct Service {
    shared: Shared,
    trigger: mpsc::Sender<()>,
    requests: mpsc::Receiver<()>,
}

impl Service {
    pub fn new(config: Config, deps: Deps) -> Result<Self, SourceError> {
        let translation = &config.translation;
        let base = base_url(&translation.location, deps.vertex_base_url.as_deref());
        let location = (translation.project.as_str(), translation.location.as_str());
        let vertex = Vertex::new(deps.http, deps.tokens, location, &base);
        Ok(Self::assemble(
            config,
            (deps.store, Sources::new()?),
            vertex,
            (deps.decisions, deps.members),
        ))
    }

    fn assemble(
        config: Config,
        (store, sources): (Store, Sources),
        vertex: Vertex,
        (decisions, members): (Option<gemini::Client>, Members),
    ) -> Self {
        let (trigger, requests) = mpsc::channel(1);
        let judge = decisions.map(|client| Judge::new(client, vertex.clone()));
        let models = Models::new(vertex, config.translation.rows.clone());
        let metrics = Arc::new(Metrics::new(&config.targets));
        Self {
            shared: Shared {
                config,
                store,
                sources,
                models,
                judge,
                members,
                metrics,
                clock: Arc::new(OffsetDateTime::now_utc),
                retry: TRANSLATION,
                collected_backoff: Mutex::default(),
            },
            trigger,
            requests,
        }
    }

    pub fn trigger(&self) -> CollectTrigger {
        CollectTrigger(self.trigger.clone())
    }

    pub fn metrics(&self) -> Arc<Metrics> {
        Arc::clone(&self.shared.metrics)
    }

    pub async fn run(self, supervisor: &Supervisor) {
        self.run_owned(supervisor.clone()).await;
    }

    pub async fn run_owned(self, supervisor: Supervisor) {
        let shutdown = supervisor.stop().clone();
        let shared = Arc::new(self.shared);
        log_start(&shared);
        let rows = RowsLoop::new(&shared.config.translation.rows);
        let mut tasks = tokio::task::JoinSet::new();
        let collect = collect_loop(Arc::clone(&shared), self.requests, shutdown.clone());
        supervisor.spawn(&mut tasks, "schedule-poster-collect", async move {
            collect.await;
            Ok(())
        });
        let translate = rows_loop(Arc::clone(&shared), rows, shutdown.clone());
        supervisor.spawn(&mut tasks, "schedule-poster-rows", async move {
            translate.await;
            Ok(())
        });
        let collected = collected_loop(Arc::clone(&shared), shutdown.clone());
        supervisor.spawn(&mut tasks, "schedule-poster-collected", async move {
            collected.await;
            Ok(())
        });
        if shared.detects_changes() {
            let detect = changes_loop(shared, ChangesLoop::default(), shutdown);
            supervisor.spawn(&mut tasks, "schedule-poster-changes", async move {
                detect.await;
                Ok(())
            });
        }
        while tasks.join_next().await.is_some() {}
        tracing::info!("Schedule poster service stopped");
    }
}

fn log_start(shared: &Shared) {
    let config = &shared.config;
    let rows = &config.translation.rows;
    tracing::info!(
        targets = config.targets.len(),
        poll_interval = ?config.poll_interval(),
        auto_review = shared.judge.is_some(),
        rows_extract_model = rows.extract.model,
        rows_extract_thinking_level = rows.extract.thinking_level.as_str(),
        rows_translate_model = rows.translate.model,
        rows_translate_thinking_level = rows.translate.thinking_level.as_str(),
        change_detection = shared.detects_changes(),
        change_poll_interval = ?config.change_poll_interval(),
        rows_match_model = rows.matching.model,
        rows_match_thinking_level = rows.matching.thinking_level.as_str(),
        schedule_info_min = rows.decide.schedule_info_min,
        "Starting schedule poster service"
    );
}

fn report(task: &str, outcome: Result<(), Failure>) {
    if let Err(error) = outcome {
        tracing::error!(task, error = %render(&error), "Schedule poster task failed");
    }
}

async fn collect_loop(
    shared: Arc<Shared>,
    mut requests: mpsc::Receiver<()>,
    shutdown: CancellationToken,
) {
    let mut wake = Instant::now() + INITIAL_COLLECT_WAIT;
    loop {
        tokio::select! {
            biased;
            () = shutdown.clone().cancelled_owned() => return,
            _ = tokio::time::timeout_at(wake, requests.recv()) => {}
        }
        let outcome = tokio::select! {
            biased;
            () = shutdown.clone().cancelled_owned() => return,
            outcome = Box::pin(shared.collect()) => outcome,
        };
        report("collect", outcome);
        wake = Instant::now() + shared.config.poll_interval();
    }
}

async fn start_ticker(
    shutdown: CancellationToken,
    wait: Duration,
    interval: Duration,
) -> Option<Interval> {
    tokio::select! {
        biased;
        () = shutdown.cancelled_owned() => return None,
        () = tokio::time::sleep(wait) => {}
    }
    let mut ticker = tokio::time::interval_at(Instant::now(), interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    Some(ticker)
}

async fn rows_loop(shared: Arc<Shared>, mut state: RowsLoop, shutdown: CancellationToken) {
    let Some(mut ticker) =
        start_ticker(shutdown.clone(), INITIAL_TRANSLATE, TRANSLATE_INTERVAL).await
    else {
        return;
    };
    while shutdown.run_until_cancelled(ticker.tick()).await.is_some() {
        let Some(outcome) = shutdown
            .run_until_cancelled(Box::pin(shared.extract_pending_rows(&mut state)))
            .await
        else {
            return;
        };
        report("rows", outcome);
    }
}

async fn collected_loop(shared: Arc<Shared>, shutdown: CancellationToken) {
    let Some(mut ticker) =
        start_ticker(shutdown.clone(), INITIAL_COLLECTED, COLLECTED_INTERVAL).await
    else {
        return;
    };
    while shutdown.run_until_cancelled(ticker.tick()).await.is_some() {
        let Some(outcome) = shutdown
            .run_until_cancelled(Box::pin(shared.sync_collected_schedules()))
            .await
        else {
            return;
        };
        report("collected", outcome);
    }
}

async fn changes_loop(shared: Arc<Shared>, mut state: ChangesLoop, shutdown: CancellationToken) {
    let interval = shared.config.change_poll_interval();
    let Some(mut ticker) = start_ticker(shutdown.clone(), INITIAL_COLLECT_WAIT, interval).await
    else {
        return;
    };
    while shutdown.run_until_cancelled(ticker.tick()).await.is_some() {
        let Some(outcome) = shutdown
            .run_until_cancelled(Box::pin(shared.detect_changes(&mut state)))
            .await
        else {
            return;
        };
        report("changes", outcome);
    }
}

pub(super) fn ago(now: OffsetDateTime, duration: Duration) -> OffsetDateTime {
    now - time::Duration::try_from(duration).unwrap_or(time::Duration::ZERO)
}

pub(super) fn purge_cutoff(now: OffsetDateTime) -> time::Date {
    ago(now, RETENTION).to_offset(super::dates::jst()).date()
}

impl Shared {
    pub(super) async fn collect(&self) -> Result<(), Failure> {
        let now = self.now();
        let auto_review = self.judge.is_some();
        let mut errors = self.collect_x_targets(now, auto_review).await;
        let community: Vec<String> = self
            .config
            .targets
            .iter()
            .filter(|t| t.youtube_community)
            .map(|t| t.channel_id.clone())
            .collect();
        errors.extend(
            self.collect_community(community, now, auto_review)
                .await
                .err(),
        );
        errors.extend(self.collect_thumbnails(now, auto_review).await.err());
        errors.extend(self.hand_over_unreviewed(now, auto_review).await.err());
        if auto_review {
            errors.extend(self.auto_review().await.err());
        }
        errors.extend(self.expire_and_purge(now).await);
        Failure::join(errors).map_or(Ok(()), Err)
    }

    async fn collect_x_targets(&self, now: OffsetDateTime, auto_review: bool) -> Vec<Failure> {
        let mut errors = Vec::new();
        let cutoff = ago(now, LOOKBACK);
        for target in self
            .config
            .targets
            .iter()
            .filter(|t| !t.x_user_id.is_empty())
        {
            let mut candidates = Vec::new();
            let end = self
                .collect_pages(target, MAX_TIMELINE_PAGES, |page| {
                    take_page(page, target, cutoff, &mut candidates)
                })
                .await;
            if let Some(error) = end.into_error() {
                errors.push(Failure::wrap(
                    format!("collect target {}", target.x_user_id),
                    error,
                ));
            }
            let inserted = self.store.insert_candidates(&candidates, auto_review).await;
            match inserted {
                Ok(0) => {}
                Ok(inserted) => tracing::info!(
                    channel_id = target.channel_id,
                    inserted,
                    "Schedule poster candidates found"
                ),
                Err(e) => errors.push(Failure::wrap("insert schedule poster candidates", e)),
            }
        }
        errors
    }

    async fn expire_and_purge(&self, now: OffsetDateTime) -> Vec<Failure> {
        let expired = self.store.expire_pending(ago(now, LOOKBACK)).await;
        let purged = self.store.purge(purge_cutoff(now), PURGE_BATCH).await;
        [
            expired
                .err()
                .map(|e| Failure::wrap("expire schedule poster candidates", e)),
            purged
                .err()
                .map(|e| Failure::wrap("purge schedule posters", e)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    async fn collect_community(
        &self,
        channel_ids: Vec<String>,
        now: OffsetDateTime,
        auto_review: bool,
    ) -> Result<(), Failure> {
        let scan = CommunityScan {
            channel_ids,
            since: ago(now, LOOKBACK),
            text_pattern: if auto_review {
                String::new()
            } else {
                POSTER_TEXT_EXPR.to_owned()
            },
        };
        let inserted = self
            .store
            .insert_community_candidates(&scan, auto_review)
            .await
            .map_err(|e| Failure::wrap("collect community schedule posters", e))?;
        if inserted > 0 {
            tracing::info!(inserted, "Schedule poster community candidates found");
        }
        Ok(())
    }

    async fn hand_over_unreviewed(
        &self,
        now: OffsetDateTime,
        auto_review: bool,
    ) -> Result<(), Failure> {
        let (before, reason) = if auto_review {
            (ago(now, HAND_OVER_AFTER), ReviewRequestReason::Stale)
        } else {
            (now, ReviewRequestReason::AutoReviewOff)
        };
        let handed = self
            .store
            .hand_over_unreviewed(before, reason)
            .await
            .map_err(|e| Failure::wrap("hand over unreviewed schedule posters", e))?;
        if handed > 0 {
            tracing::warn!(
                handed_over = handed,
                auto_review,
                "Schedule poster unreviewed candidates handed over"
            );
        }
        Ok(())
    }

    async fn statuses(
        &self,
        target: &Target,
        cursor: &str,
        deadline: Instant,
    ) -> Result<StatusPage, FetchError> {
        if Instant::now() >= deadline {
            return Err(SourceError::Incomplete("page deadline elapsed").into());
        }
        let request = self.sources.statuses(&target.x_user_id, cursor);
        let page = tokio::time::timeout_at(deadline, request)
            .await
            .unwrap_or_else(|_| Err(SourceError::Incomplete("page deadline elapsed").into()));
        let result = if page.is_ok() {
            XPage::Succeeded
        } else {
            XPage::Failed
        };
        self.metrics.x_page(&target.channel_id, result);
        page
    }

    pub(super) async fn collect_pages(
        &self,
        target: &Target,
        max_pages: usize,
        mut take: impl FnMut(&StatusPage) -> bool,
    ) -> PageEnd {
        let mut cursor = String::new();
        let mut cursors = std::collections::HashSet::new();
        let mut retries_left = MAX_TIMELINE_RETRIES_PER_ACCOUNT;
        for number in 1..=max_pages {
            let deadline = Instant::now() + REQUEST_TIMEOUT;
            let mut policy = X_TIMELINE;
            policy.max_attempts = policy.max_attempts.min(1 + retries_left);
            let mut page_retries = 0;
            let hooks = Hooks {
                should_retry: |error: &FetchError| error.retryable,
                on_retry: |attempt: u32, _: &FetchError| {
                    page_retries = attempt;
                    tracing::warn!(
                        channel_id = target.channel_id,
                        page = number,
                        attempt,
                        status = 500,
                        "Schedule poster timeline page eligible for retry"
                    );
                },
            };
            let result = retry::retry(&policy, Some(deadline), hooks, || {
                self.statuses(target, &cursor, deadline)
            })
            .await;
            let page = match result {
                Ok(page) => page,
                Err(failure) => return PageEnd::SourceError(failure.into_error().source),
            };
            if page_retries > 0 {
                retries_left -= page_retries;
                tracing::info!(
                    channel_id = target.channel_id,
                    page = number,
                    page_retries,
                    "Schedule poster timeline page recovered after retry"
                );
            }
            if page.results.is_empty() || take(&page) || page.cursor.bottom.is_empty() {
                return PageEnd::Completed;
            }
            if !cursors.insert(page.cursor.bottom.clone()) {
                return PageEnd::CursorLoop;
            }
            cursor = page.cursor.bottom;
        }
        PageEnd::MaxPages
    }

    async fn collect_thumbnails(
        &self,
        now: OffsetDateTime,
        auto_review: bool,
    ) -> Result<(), Failure> {
        let mut thumbnails = Vec::new();
        let mut errors = Vec::new();
        let videos: Vec<(String, String)> = self
            .config
            .targets
            .iter()
            .flat_map(|target| {
                target
                    .youtube_thumbnail_video_ids
                    .iter()
                    .map(|video_id| (target.channel_id.clone(), video_id.clone()))
            })
            .collect();
        for (channel_id, video_id) in videos {
            let url = format!("https://{THUMBNAIL_HOST}/vi/{video_id}/maxresdefault.jpg");
            match self.sources.image(&url).await {
                Ok(image) => thumbnails.push(ThumbnailCandidate {
                    channel_id,
                    video_id,
                    image,
                    posted_at: now,
                }),
                Err(e) => errors.push(Failure::wrap(format!("collect thumbnail {video_id}"), e)),
            }
        }
        match self
            .store
            .insert_thumbnail_candidates(&thumbnails, auto_review)
            .await
        {
            Ok(0) => {}
            Ok(inserted) => tracing::info!(inserted, "Schedule poster thumbnail candidates found"),
            Err(e) => errors.push(Failure::wrap(
                "insert schedule poster thumbnail candidates",
                e,
            )),
        }
        Failure::join(errors).map_or(Ok(()), Err)
    }
}

fn take_page(
    page: &StatusPage,
    target: &Target,
    cutoff: OffsetDateTime,
    candidates: &mut Vec<Candidate>,
) -> bool {
    let own: Vec<&Status> = page
        .results
        .iter()
        .filter(|item| item.author.id == target.x_user_id && !item.reposted())
        .collect();
    let recent: Vec<(&Status, OffsetDateTime)> = own
        .iter()
        .map(|item| (*item, super::dates::unix(item.created_timestamp)))
        .filter(|(_, posted_at)| *posted_at >= cutoff)
        .collect();
    candidates.extend(
        recent
            .iter()
            .filter(|(item, _)| item.original())
            .filter_map(|(item, posted_at)| candidate_from(item, target, *posted_at)),
    );
    !own.is_empty() && recent.is_empty()
}

fn candidate_from(item: &Status, target: &Target, posted_at: OffsetDateTime) -> Option<Candidate> {
    if !POSTER_TEXT.is_match(&item.text) {
        return None;
    }
    let photo = item.first_photo()?;
    if https_host(&photo).as_deref() != Some(IMAGE_HOST) {
        tracing::warn!(
            post_id = item.id,
            image_url = photo,
            "Schedule poster photo skipped: unexpected image URL"
        );
        return None;
    }
    let id = item.id.parse::<i64>().ok().filter(|id| *id > 0)?;
    Some(Candidate {
        id,
        channel_id: target.channel_id.clone(),
        x_user_id: target.x_user_id.clone(),
        post_url: format!("https://x.com/i/status/{}", item.id),
        image_url: photo,
        text_excerpt: item.text.chars().take(EXCERPT_RUNES).collect(),
        posted_at,
    })
}
