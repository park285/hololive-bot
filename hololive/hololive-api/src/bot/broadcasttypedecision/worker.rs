use std::collections::HashSet;
use std::future::Future;
use std::time::{Duration, SystemTime};

use hololive_api_shared::gemini::{self, ApiKey};
use hololive_api_shared::netguard;
use hololive_bot_commands::broadcasttype::{Decision, Signals, Type, VideoInput, classify_video};
use hololive_bot_commands::thumbnails::{Downloader, Thumbnail, ThumbnailError};
use hololive_shared::postgres::Pool;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::question::{BadAnswerError, decision_request, parse_answer};
use super::store::{
    Candidate, CandidateQuery, Outcome, PgStore, Store, StoreError, StoredDecision,
};

pub const PASS_INTERVAL: Duration = Duration::from_mins(10);
pub const RECENT_WINDOW: Duration = Duration::from_hours(3 * 24);
pub const HISTORY_WINDOW: Duration = Duration::from_hours(365 * 24);
pub const FULL_SCAN_INTERVAL: Duration = Duration::from_hours(24);
pub const END_GRACE: Duration = Duration::from_hours(1);
pub const PAGE_SIZE: i64 = 200;
pub const REQUEST_GAP: Duration = Duration::from_secs(3);
pub const MAX_DECISIONS_PER_PASS: usize = 100;
pub const MAX_CONSECUTIVE_FAILURES: usize = 3;

#[derive(Debug, thiserror::Error)]
pub enum WorkerBuildError {
    #[error("build gemini decisions client: {0}")]
    Gemini(#[from] gemini::Error),
    #[error("build thumbnail downloader: {0}")]
    Thumbnails(#[from] netguard::Error),
}

#[derive(Debug, thiserror::Error)]
pub enum DecideError {
    #[error("download thumbnail: {0}")]
    Thumbnail(#[from] ThumbnailError),
    #[error("encode stream facts: {0}")]
    Encode(#[from] serde_json::Error),
    #[error("broadcast type decision cancelled")]
    Cancelled,
    #[error("decide broadcast type: {0}")]
    Gemini(#[from] gemini::Error),
    #[error("{0}")]
    Answer(#[from] BadAnswerError),
    #[error("{0}")]
    Store(#[from] StoreError),
}

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("{0}")]
    Store(#[from] StoreError),
    #[error("broadcast type decision worker cancelled")]
    Cancelled,
    #[error("gemini decisions service unavailable: {0}")]
    Unavailable(#[source] gemini::Error),
    #[error("stop after {count} consecutive failures: {source}")]
    ConsecutiveFailures {
        count: usize,
        #[source]
        source: Box<DecideError>,
    },
}

pub trait Judge: Send + Sync {
    fn decide(
        &self,
        request: &gemini::Request,
    ) -> impl Future<Output = Result<gemini::Response, gemini::Error>> + Send;
}

pub trait Thumbnails: Send + Sync {
    fn download(
        &self,
        video_id: &str,
        thumbnail_url: &str,
    ) -> impl Future<Output = Result<Thumbnail, ThumbnailError>> + Send;
}

#[derive(Clone, Debug)]
pub struct GeminiJudge(gemini::Client);

impl GeminiJudge {
    pub fn new(api_key: ApiKey) -> Result<Self, gemini::Error> {
        gemini::Client::new(api_key).map(Self)
    }

    pub const fn from_client(client: gemini::Client) -> Self {
        Self(client)
    }
}

impl Judge for GeminiJudge {
    async fn decide(&self, request: &gemini::Request) -> Result<gemini::Response, gemini::Error> {
        self.0.decide(request).await
    }
}

#[derive(Clone, Debug)]
pub struct ThumbnailDownloader(Downloader);

impl ThumbnailDownloader {
    pub fn new() -> Result<Self, netguard::Error> {
        Downloader::new().map(Self)
    }

    pub const fn from_downloader(downloader: Downloader) -> Self {
        Self(downloader)
    }
}

impl Thumbnails for ThumbnailDownloader {
    async fn download(
        &self,
        video_id: &str,
        thumbnail_url: &str,
    ) -> Result<Thumbnail, ThumbnailError> {
        self.0.download(video_id, thumbnail_url).await
    }
}

struct PassProgress {
    budget: usize,
    failures: usize,
}

pub struct Worker<S, J, T> {
    store: S,
    judge: J,
    thumbnails: T,
    clock: Box<dyn Fn() -> SystemTime + Send + Sync>,
    gap: Duration,
    last_call: Option<Instant>,
    pub(super) last_full_scan: Option<SystemTime>,
    pub(super) full_scanning: bool,
    pub(super) failed: HashSet<String>,
}

impl Worker<PgStore, GeminiJudge, ThumbnailDownloader> {
    pub fn new(pool: Pool, api_key: ApiKey) -> Result<Self, WorkerBuildError> {
        Ok(Self::with_parts(
            PgStore::new(pool),
            GeminiJudge::new(api_key)?,
            ThumbnailDownloader::new()?,
        ))
    }
}

impl<S, J, T> Worker<S, J, T>
where
    S: Store,
    J: Judge,
    T: Thumbnails,
{
    pub fn with_parts(store: S, judge: J, thumbnails: T) -> Self {
        Self {
            store,
            judge,
            thumbnails,
            clock: Box::new(SystemTime::now),
            gap: REQUEST_GAP,
            last_call: None,
            last_full_scan: None,
            full_scanning: false,
            failed: HashSet::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn set_clock(&mut self, clock: impl Fn() -> SystemTime + Send + Sync + 'static) {
        self.clock = Box::new(clock);
    }

    #[cfg(test)]
    pub(super) const fn set_gap(&mut self, gap: Duration) {
        self.gap = gap;
    }

    pub async fn run(&mut self, cancel: CancellationToken) {
        tracing::info!(
            model = gemini::MODEL,
            "Starting broadcast type decision worker"
        );
        self.run_pass(&cancel).await;
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                () = tokio::time::sleep(PASS_INTERVAL) => self.run_pass(&cancel).await,
            }
        }
    }

    async fn run_pass(&mut self, cancel: &CancellationToken) {
        if let Err(error) = self.pass(cancel).await
            && !cancel.is_cancelled()
        {
            tracing::error!(err = %error, "Broadcast type decision pass failed");
        }
    }

    pub async fn pass(&mut self, cancel: &CancellationToken) -> Result<(), WorkerError> {
        let now = (self.clock)();
        let full = self
            .last_full_scan
            .is_none_or(|prev| now.duration_since(prev).unwrap_or_default() >= FULL_SCAN_INTERVAL);
        let since = if full {
            if !self.full_scanning {
                self.failed.clear();
                self.full_scanning = true;
            }
            now - HISTORY_WINDOW
        } else {
            now - RECENT_WINDOW
        };
        let finished = self.decide_since(cancel, since).await?;
        if full && finished {
            self.last_full_scan = Some(now);
            self.full_scanning = false;
        }
        Ok(())
    }

    async fn decide_since(
        &mut self,
        cancel: &CancellationToken,
        since: SystemTime,
    ) -> Result<bool, WorkerError> {
        let mut cursor_at: Option<SystemTime> = None;
        let mut cursor_id = String::new();
        let mut progress = PassProgress {
            budget: MAX_DECISIONS_PER_PASS,
            failures: 0,
        };
        loop {
            if cancel.is_cancelled() {
                return Err(WorkerError::Cancelled);
            }
            let ended_before = (self.clock)() - END_GRACE;
            let page = cancel
                .run_until_cancelled(self.store.candidates(CandidateQuery {
                    since,
                    ended_before,
                    cursor_at,
                    cursor_video_id: &cursor_id,
                    limit: PAGE_SIZE,
                }))
                .await
                .ok_or(WorkerError::Cancelled)??;
            let count = page.len();
            let last = page.last().map(|row| (row.sort_at, row.video_id.clone()));
            if !self.decide_page(cancel, &page, &mut progress).await? {
                return Ok(false);
            }
            if i64::try_from(count).unwrap_or(i64::MAX) < PAGE_SIZE {
                return Ok(true);
            }
            if let Some((at, id)) = last {
                cursor_at = Some(at);
                cursor_id = id;
            }
        }
    }

    async fn decide_page(
        &mut self,
        cancel: &CancellationToken,
        page: &[Candidate],
        progress: &mut PassProgress,
    ) -> Result<bool, WorkerError> {
        for candidate in page {
            if cancel.is_cancelled() {
                return Err(WorkerError::Cancelled);
            }
            if self.should_skip(candidate) {
                continue;
            }
            if progress.budget == 0 {
                return Ok(false);
            }
            progress.budget -= 1;
            self.handle_candidate(cancel, candidate, &mut progress.failures)
                .await?;
        }
        Ok(true)
    }

    fn should_skip(&self, candidate: &Candidate) -> bool {
        self.failed.contains(&candidate.video_id)
            || classify_video(
                VideoInput {
                    video_id: &candidate.video_id,
                    channel_id: &candidate.channel_id,
                    topic_id: &candidate.topic_id,
                    title: &candidate.title,
                },
                Signals::default(),
            )
            .kind
                != Type::Unknown
    }

    async fn handle_candidate(
        &mut self,
        cancel: &CancellationToken,
        candidate: &Candidate,
        failures: &mut usize,
    ) -> Result<(), WorkerError> {
        match self.decide(cancel, candidate).await {
            Ok(()) => *failures = 0,
            Err(DecideError::Cancelled) => return Err(WorkerError::Cancelled),
            Err(DecideError::Gemini(error)) if error.is_unavailable() => {
                return Err(WorkerError::Unavailable(error));
            }
            Err(DecideError::Thumbnail(error)) if error.is_not_found() => {
                self.failed.insert(candidate.video_id.clone());
                tracing::info!(
                    video_id = candidate.video_id,
                    err = %error,
                    "Broadcast type decision skipped missing thumbnail"
                );
            }
            Err(error) => {
                *failures += 1;
                self.failed.insert(candidate.video_id.clone());
                tracing::warn!(
                    video_id = candidate.video_id,
                    err = %error,
                    "Broadcast type decision skipped"
                );
                if *failures >= MAX_CONSECUTIVE_FAILURES {
                    return Err(WorkerError::ConsecutiveFailures {
                        count: *failures,
                        source: Box::new(error),
                    });
                }
            }
        }
        Ok(())
    }

    pub async fn decide(
        &mut self,
        cancel: &CancellationToken,
        candidate: &Candidate,
    ) -> Result<(), DecideError> {
        let thumb = cancel
            .run_until_cancelled(
                self.thumbnails
                    .download(&candidate.video_id, &candidate.thumbnail_url),
            )
            .await
            .ok_or(DecideError::Cancelled)??;
        let request = decision_request(candidate, thumb.content_type, thumb.data.to_vec())?;
        if !self.pace(cancel).await {
            return Err(DecideError::Cancelled);
        }
        let response = match cancel
            .run_until_cancelled(self.judge.decide(&request))
            .await
        {
            Some(Ok(response)) => response,
            None => return Err(DecideError::Cancelled),
            Some(Err(error)) if error.is_blocked() => {
                tracing::warn!(
                    video_id = candidate.video_id,
                    err = %error,
                    "Broadcast type decision input blocked"
                );
                self.save_outcome(candidate, Outcome::Blocked, None).await?;
                return Ok(());
            }
            Some(Err(error)) => return Err(DecideError::Gemini(error)),
        };
        let answer = parse_answer(&response)?;
        tracing::info!(
            video_id = candidate.video_id,
            broadcast_type = answer.kind.code(),
            confidence = answer.confidence,
            input_tokens = response.usage.total_input_tokens,
            "Broadcast type decided"
        );
        self.save_outcome(candidate, Outcome::Decided, Some(answer))
            .await?;
        Ok(())
    }

    async fn save_outcome(
        &self,
        candidate: &Candidate,
        outcome: Outcome,
        decision: Option<Decision>,
    ) -> Result<(), StoreError> {
        self.store
            .save(&StoredDecision {
                video_id: candidate.video_id.clone(),
                title: candidate.title.clone(),
                outcome,
                kind: decision.map(|item| item.kind),
                confidence: decision.map(|item| item.confidence),
                model: gemini::MODEL.to_owned(),
            })
            .await
    }

    async fn pace(&mut self, cancel: &CancellationToken) -> bool {
        if cancel.is_cancelled() {
            return false;
        }
        if !self.gap.is_zero()
            && let Some(last) = self.last_call
            && let Some(wait) = (last + self.gap).checked_duration_since(Instant::now())
            && !wait.is_zero()
        {
            tokio::select! {
                () = cancel.cancelled() => return false,
                () = tokio::time::sleep(wait) => {}
            }
        }
        self.last_call = Some(Instant::now());
        true
    }
}
