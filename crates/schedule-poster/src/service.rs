use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use hololive_api_shared::gemini::{self, adc::TokenSource};
use hololive_api_shared::scheduleposter::{
    CommunityScan, Image, ReviewRequestReason, Store, ThumbnailCandidate,
};
use hololive_shared::failure::Failure;
use hololive_store::member::Roster;
use regex::Regex;
use time::OffsetDateTime;
use tokio::sync::{mpsc, watch};

use super::collected::CollectedBackoff;
use super::config::Config;
use super::judge::Judge;
use super::metrics::Metrics;
use super::models::Models;
use super::retry::{Policy, TRANSLATION};
use super::source::{SourceError, Sources, THUMBNAIL_HOST};
use super::vertex::{Vertex, base_url};

mod candidates;
mod runner;
#[cfg(test)]
mod tests;
pub mod timeline;

pub const LOOKBACK: Duration = Duration::from_hours(8 * 24);
pub const RETENTION: Duration = Duration::from_hours(60 * 24);
pub const PURGE_BATCH: i64 = 100;
const EXCERPT_RUNES: usize = 500;
const HAND_OVER_AFTER: Duration = Duration::from_hours(6);
const X_DEMAND_POLLS: u32 = 2;
pub const POSTER_TEXT_EXPR: &str = "週間|今週|来週|スケジュール|schedule|weekly";

pub static POSTER_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("(?i){POSTER_TEXT_EXPR}")).expect("poster text compiles"));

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
pub enum ImageError {
    #[error("load stored poster image")]
    Store(#[source] hololive_api_shared::scheduleposter::Error),
    #[error("poster image unavailable")]
    Unavailable(#[source] SourceError),
    #[error("poster image unavailable: it changed after it was collected")]
    Changed,
}

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("members are not loaded")]
pub struct MembersUnavailable;

pub struct Shared {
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
            && hololive_shared::hex::hex(&hololive_shared::sha256::sha256(&fetched.data))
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
        let vertex = Vertex::new(
            deps.http,
            deps.tokens,
            (&translation.project, &translation.location),
            &base,
        );
        Ok(Self::assemble(
            config,
            deps.store,
            Sources::new()?,
            vertex,
            deps.decisions,
            deps.members,
        ))
    }

    fn assemble(
        config: Config,
        store: Store,
        sources: Sources,
        vertex: Vertex,
        decisions: Option<gemini::Client>,
        members: Members,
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
}

pub fn ago(now: OffsetDateTime, duration: Duration) -> OffsetDateTime {
    now - time::Duration::try_from(duration).unwrap_or(time::Duration::ZERO)
}

pub fn purge_cutoff(now: OffsetDateTime) -> time::Date {
    ago(now, RETENTION).to_offset(super::dates::JST).date()
}

impl Shared {
    pub(super) async fn collect(&self) -> Result<(), Failure> {
        let now = self.now();
        let auto_review = self.judge.is_some();
        let mut errors = self.collect_candidates(now, auto_review).await;
        errors.extend(self.want_x_timelines(now).await.err());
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

    async fn want_x_timelines(&self, now: OffsetDateTime) -> Result<(), Failure> {
        let accounts: Vec<String> = self
            .config
            .targets
            .iter()
            .filter(|target| !target.x_user_id.is_empty())
            .map(|target| target.x_user_id.clone())
            .collect();
        if accounts.is_empty() {
            return Ok(());
        }
        let until = now + self.config.poll_interval() * X_DEMAND_POLLS;
        self.store
            .want_x_timelines(&accounts, ago(now, LOOKBACK), until)
            .await
            .map(drop)
            .map_err(|e| Failure::wrap("register X timeline demand", e))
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
