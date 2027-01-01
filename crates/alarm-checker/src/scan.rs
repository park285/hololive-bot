use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hololive_alarm_core::kv::{Hashes, Kv};
use hololive_alarm_core::ledger::{self, Notification};
use hololive_alarm_core::payload::Stream;
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

pub use self::staging::Unstaged;
use super::dedup::Dedup;
use super::holodex::LiveSource;
use super::metrics::Metrics;
use super::policy::{Policy, Window};
use super::sessions::{Session, Sessions};
use super::targets::{ChannelRooms, Subscribers};
use super::tier::{Tiers, scheduled_check};
use super::{error::Error, stream::channel_of, work::concurrently};

mod staging;
#[cfg(test)]
mod tests;

const CHANNEL_CONCURRENCY: usize = 16;
pub const HOLODEX_BUDGET: Duration = Duration::from_secs(25);

pub type Streams = HashMap<String, Vec<Stream>>;
pub type Rooms = HashMap<String, HashSet<String>>;

pub struct Shared<K> {
    pub dedup: Dedup<K>,
    pub subscribers: Subscribers,
    pub sessions: Sessions,
    pub ledger: ledger::Store,
    pub metrics: Arc<Metrics>,
    pub tiers: Mutex<Tiers>,
    pub unstaged: Unstaged,
}

impl<K> Shared<K> {
    pub fn tiers(&self) -> MutexGuard<'_, Tiers> {
        self.tiers.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone, Copy)]
pub struct Loaded<'a> {
    pub sessions: &'a [Session],
    pub streams: &'a Streams,
    pub rooms: &'a HashMap<String, ChannelRooms>,
}

pub struct Context {
    pub policy: Policy,
    pub now: OffsetDateTime,
    pub observed: HashMap<String, OffsetDateTime>,
    pub settled: Rooms,
}

pub struct Work {
    pub channel: String,
    pub streams: Vec<Stream>,
    pub rooms: ChannelRooms,
    pub window: Window,
}

#[derive(Default)]
struct Inputs {
    due: Vec<String>,
    streams: Streams,
    observed: HashMap<String, OffsetDateTime>,
    rooms: HashMap<String, ChannelRooms>,
    settled: Rooms,
}

#[derive(Default)]
struct Collected {
    notifications: Vec<Notification>,
    errors: Vec<Error>,
}

#[derive(Debug, Default)]
pub struct Checked {
    pub notifications: Vec<Notification>,
    pub error: Option<Error>,
}

pub struct Scan<S, K> {
    source: S,
    shared: Arc<Shared<K>>,
    lookback: time::Duration,
}

pub async fn fetch<S: LiveSource>(
    source: &S,
    due: &[String],
    budget: Duration,
) -> Result<Streams, Error> {
    if due.is_empty() {
        return Ok(Streams::new());
    }
    let streams = tokio::time::timeout(budget, source.live_status(due))
        .await
        .map_err(|_| Error::HolodexBudget)?
        .map_err(Error::Holodex)?;
    let mut grouped = Streams::new();
    for stream in streams {
        let channel = channel_of(&stream).to_owned();
        if !channel.is_empty() {
            grouped.entry(channel).or_default().push(stream);
        }
    }
    Ok(grouped)
}

fn merge_sorted(left: Vec<String>, right: Vec<String>) -> Vec<String> {
    let mut merged: Vec<String> = left
        .into_iter()
        .chain(right)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .collect();
    merged.sort_unstable();
    merged.dedup();
    merged
}

fn first_timestamp(primary: Option<Timestamp>, fallback: Option<Timestamp>) -> Option<Timestamp> {
    primary.or_else(|| fallback.map(Timestamp::utc))
}

fn fill_text(target: &mut String, source: &str) {
    if target.is_empty() {
        source.clone_into(target);
    }
}

fn fill_missing(target: &mut Stream, source: &Stream) {
    if source.is_live() && !target.is_live() {
        target.status.clone_from(&source.status);
    }
    fill_text(&mut target.title, &source.title);
    fill_text(&mut target.channel_id, channel_of(source));
    fill_text(&mut target.channel_name, &source.channel_name);
    fill_text(&mut target.status, &source.status);
    target.is_premiere |= source.is_premiere;
    target.start_scheduled = first_timestamp(target.start_scheduled, source.start_scheduled);
    target.start_actual = first_timestamp(target.start_actual, source.start_actual);
    fill_text(&mut target.thumbnail, &source.thumbnail);
    fill_text(&mut target.topic_id, &source.topic_id);
    fill_text(&mut target.link, &source.link);
    if target.channel.is_none() {
        target.channel.clone_from(&source.channel);
    }
    if target.collabo_talent_names.is_empty() {
        target
            .collabo_talent_names
            .clone_from(&source.collabo_talent_names);
    }
}

fn merge_sessions(streams: &mut Streams, sessions: &[Session]) -> HashMap<String, OffsetDateTime> {
    let mut observed = HashMap::new();
    for session in sessions {
        let stream = &session.stream;
        let channel = channel_of(stream);
        if channel.is_empty() || stream.id.is_empty() {
            continue;
        }
        if let Some(at) = session.observed_at.filter(|_| stream.is_live()) {
            observed.insert(stream.id.clone(), at);
        }
        let listed = streams.entry(channel.to_owned()).or_default();
        match listed.iter_mut().find(|existing| existing.id == stream.id) {
            Some(existing) => fill_missing(existing, stream),
            None => listed.push(stream.clone()),
        }
    }
    observed
}

impl<S: LiveSource, K: Kv + Hashes> Scan<S, K> {
    pub const fn new(source: S, shared: Arc<Shared<K>>, lookback: time::Duration) -> Self {
        Self {
            source,
            shared,
            lookback,
        }
    }

    pub async fn check(&self, policy: &Policy, now: OffsetDateTime) -> Checked {
        let (current, collected) = self.gather(policy, now).await;
        match collected {
            Ok(collected) => self.finish(collected, current.as_ref(), now).await,
            Err(error) => self.recover_after(current.as_ref(), now, error).await,
        }
    }

    async fn gather(
        &self,
        policy: &Policy,
        now: OffsetDateTime,
    ) -> (Option<Streams>, Result<Collected, Error>) {
        let due = match self.ready(now).await {
            Ok(due) => due,
            Err(error) => return (None, Err(error)),
        };
        let fetched = fetch(&self.source, &due, HOLODEX_BUDGET).await;
        let current = fetched.as_ref().ok().cloned();
        let collected = match self.load(due, fetched, now).await {
            Ok(inputs) => Ok(self.collect(policy, inputs, now).await),
            Err(error) => Err(error),
        };
        (current, collected)
    }

    async fn ready(&self, now: OffsetDateTime) -> Result<Vec<String>, Error> {
        self.shared.unstaged.flush(&self.shared.ledger).await?;
        self.due(now).await
    }

    async fn finish(
        &self,
        collected: Collected,
        current: Option<&Streams>,
        now: OffsetDateTime,
    ) -> Checked {
        let Collected {
            mut notifications,
            mut errors,
        } = collected;
        match self.shared.recover(current, now).await {
            Ok(recovered) => notifications.extend(recovered),
            Err(error) => errors.push(error),
        }
        Checked {
            notifications,
            error: Error::join(errors),
        }
    }

    async fn recover_after(
        &self,
        current: Option<&Streams>,
        now: OffsetDateTime,
        error: Error,
    ) -> Checked {
        match self.shared.recover(current, now).await {
            Ok(notifications) => Checked {
                notifications,
                error: Some(error),
            },
            Err(recovery) => Checked {
                notifications: Vec::new(),
                error: Error::join(vec![error, recovery]),
            },
        }
    }

    async fn due(&self, now: OffsetDateTime) -> Result<Vec<String>, Error> {
        let channels = self.shared.subscribers.registry().await?;
        if channels.is_empty() {
            return Ok(Vec::new());
        }
        let due = self.shared.tiers().due(now, &channels);
        let live = match self.shared.sessions.live_channels(&channels, now).await {
            Ok(live) => live,
            Err(error) => {
                self.shared
                    .metrics
                    .persisted("channel_load_error", "live", 1);
                tracing::warn!(%error, "YouTube persisted live session fallback failed");
                Vec::new()
            }
        };
        self.shared
            .metrics
            .persisted("channel_due_forced", "live", live.len());
        Ok(merge_sorted(due, live))
    }

    async fn persisted(&self, due: &[String], now: OffsetDateTime) -> Result<Vec<Session>, Error> {
        let metrics = &self.shared.metrics;
        let sessions = self
            .shared
            .sessions
            .recent(due, now)
            .await
            .inspect_err(|error| {
                metrics.persisted("load_error", "all", 1);
                tracing::warn!(%error, "YouTube persisted live session fallback failed");
            })?;
        if sessions.is_empty() {
            metrics.persisted("empty", "all", 1);
        }
        for session in &sessions {
            metrics.persisted("loaded", &session.stream.status, 1);
        }
        Ok(sessions)
    }

    async fn load(
        &self,
        due: Vec<String>,
        fetched: Result<Streams, Error>,
        now: OffsetDateTime,
    ) -> Result<Inputs, Error> {
        if due.is_empty() {
            return Ok(Inputs::default());
        }
        let sessions = self.persisted(&due, now).await;
        let mut streams = match (fetched, &sessions) {
            (Ok(streams), _) => streams,
            (Err(error), Ok(sessions)) if !sessions.is_empty() => {
                tracing::warn!(channel_count = due.len(), %error, "YouTube Holodex live status source failed; continuing with persisted live sessions");
                self.shared
                    .metrics
                    .persisted("holodex_error_continued", "all", 1);
                Streams::new()
            }
            (Err(error), _) => return Err(error),
        };
        let sessions = sessions.unwrap_or_default();
        let observed = merge_sessions(&mut streams, &sessions);
        self.apply_premieres(&mut streams).await?;
        let rooms = self.shared.subscribers.live_rooms(&due).await?;
        let settled = self
            .shared
            .guardrail(
                Loaded {
                    sessions: &sessions,
                    streams: &streams,
                    rooms: &rooms,
                },
                now,
            )
            .await;
        Ok(Inputs {
            due,
            streams,
            observed,
            rooms,
            settled,
        })
    }

    async fn apply_premieres(&self, streams: &mut Streams) -> Result<(), Error> {
        let ids: Vec<String> = streams
            .values()
            .flatten()
            .map(|stream| stream.id.clone())
            .collect();
        let premieres = self.shared.sessions.premieres(&ids).await?;
        for stream in streams.values_mut().flatten() {
            if premieres.contains(&stream.id) {
                stream.is_premiere = true;
            }
        }
        Ok(())
    }

    async fn collect(&self, policy: &Policy, mut inputs: Inputs, now: OffsetDateTime) -> Collected {
        let mut works = Vec::new();
        {
            let mut tiers = self.shared.tiers();
            for channel in inputs.due {
                let streams = inputs.streams.remove(&channel).unwrap_or_default();
                match inputs.rooms.remove(&channel) {
                    None => tiers.update(now, &channel, scheduled_check(now, &streams, policy)),
                    Some(rooms) => works.push(Work {
                        window: tiers.window(&channel, now, self.lookback),
                        channel,
                        streams,
                        rooms,
                    }),
                }
            }
        }
        let context = Arc::new(Context {
            policy: policy.clone(),
            now,
            observed: inputs.observed,
            settled: inputs.settled,
        });
        let outcomes = concurrently(CHANNEL_CONCURRENCY, works, |work| {
            let shared = Arc::clone(&self.shared);
            let context = Arc::clone(&context);
            async move { shared.channel(work, &context).await }
        })
        .await;
        let mut collected = Collected::default();
        for outcome in outcomes {
            match outcome {
                Ok(notifications) => collected.notifications.extend(notifications),
                Err(error) => collected.errors.push(error),
            }
        }
        collected
    }
}

impl<K: Kv + Hashes> Shared<K> {
    async fn channel(&self, work: Work, context: &Context) -> Result<Vec<Notification>, Error> {
        let built = self.build(&work, context).await?;
        self.unstaged
            .stage(&self.ledger, &work.channel, context.now, &built.staged)
            .await?;
        let next_check_at = scheduled_check(context.now, &work.streams, &context.policy);
        self.tiers()
            .update(context.now, &work.channel, next_check_at);
        Ok(built.direct)
    }
}
