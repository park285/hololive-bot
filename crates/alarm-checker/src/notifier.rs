use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use hololive_alarm_core::identity::dedupe_key;
use hololive_alarm_core::keys::{self, Category};
use hololive_alarm_core::kv::{Hashes, Kv};
use hololive_alarm_core::ledger::{Delivery, Notification, Publication, PublishOutcome, Publisher};
use hololive_alarm_core::payload::{DeliveryContext, Event, Stream};
use hololive_shared::privacylog::identifier_token;
use time::OffsetDateTime;

use super::dedup::{Dedup, Outstanding};
use super::policy::Policy;
use super::{
    clock::Clock,
    error::{Error, ledger_error},
    stream::{ensure_scheduled, is_upcoming},
    work::concurrently,
};

#[cfg(test)]
mod tests;

const PREPARE_CONCURRENCY: usize = 8;
const MAX_ROOM_CHARS: usize = 100;
const MAX_STREAM_CHARS: usize = 64;
const MAX_CHANNEL_CHARS: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SendResult {
    pub sent: usize,
    pub skipped: usize,
    pub failed: usize,
}

#[derive(Clone, Debug)]
struct Claimed {
    notification: Notification,
    stream_id: String,
    start: OffsetDateTime,
    claim_keys: Vec<String>,
}

#[derive(Debug)]
enum Prepared {
    Skipped,
    Failed(Error),
    Claimed(Box<Claimed>),
}

struct Batch {
    claimed: Vec<Claimed>,
    result: SendResult,
    errors: Vec<Error>,
}

struct ReleaseAbandoned<K: Kv + Hashes> {
    dedup: Dedup<K>,
    outstanding: Outstanding,
}

impl<K: Kv + Hashes> ReleaseAbandoned<K> {
    fn settled(self) {
        self.outstanding.take();
    }
}

impl<K: Kv + Hashes> Drop for ReleaseAbandoned<K> {
    fn drop(&mut self) {
        let keys = self.outstanding.take();
        if keys.is_empty() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::warn!(
                claims = keys.len(),
                "claims abandoned by a cancelled dispatch cannot be released without a runtime"
            );
            return;
        };
        self.dedup.release_detached(
            &runtime,
            keys.into_iter().collect(),
            "failed to release claims abandoned by a cancelled dispatch",
        );
    }
}

struct Resolved {
    notification: Notification,
    stream_id: String,
    channel_id: String,
    start: OffsetDateTime,
}

pub struct Notifier<K> {
    dedup: Dedup<K>,
    publisher: Publisher,
    clock: Clock,
}

fn resolve(mut notification: Notification, now: OffsetDateTime) -> Option<Resolved> {
    let stream = notification.broadcast.stream.as_mut()?;
    ensure_scheduled(stream, now);
    let start = stream
        .start_scheduled
        .filter(|start| !start.is_zero())?
        .get();
    if is_upcoming(stream) && start <= now {
        return None;
    }
    let stream_id = stream.id.trim().to_owned();
    let channel_id = resolved_channel(stream).to_owned();
    if stream_id.is_empty() || channel_id.is_empty() {
        return None;
    }
    Some(Resolved {
        notification,
        stream_id,
        channel_id,
        start,
    })
}

fn resolved_channel(stream: &Stream) -> &str {
    let channel = stream.channel_id.trim();
    match &stream.channel {
        Some(fallback) if channel.is_empty() => fallback.id.trim(),
        _ => channel,
    }
}

const fn identity(field: &'static str, problem: &'static str) -> Error {
    Error::Identity { field, problem }
}

fn identifier(field: &'static str, value: &str, limit: usize) -> Result<(), Error> {
    if value.trim().is_empty() {
        return Err(identity(field, "is empty"));
    }
    if value.trim() != value {
        return Err(identity(field, "has surrounding whitespace"));
    }
    if value.chars().count() > limit {
        return Err(identity(field, "is too long"));
    }
    Ok(())
}

fn validate(notification: &Notification) -> Result<(), Error> {
    identifier("room id", &notification.room_id, MAX_ROOM_CHARS)?;
    let broadcast = &notification.broadcast;
    let stream = broadcast
        .stream
        .as_ref()
        .ok_or(identity("stream", "is nil"))?;
    identifier("stream id", &stream.id, MAX_STREAM_CHARS)?;
    let candidates = [
        broadcast
            .channel
            .as_ref()
            .map(|channel| channel.id.as_str()),
        Some(stream.channel_id.as_str()),
        stream.channel.as_ref().map(|channel| channel.id.as_str()),
    ];
    let mut resolved = "";
    for candidate in candidates.into_iter().flatten().map(str::trim) {
        if !candidate.is_empty() && !resolved.is_empty() && candidate != resolved {
            return Err(identity("channel ids", "disagree"));
        }
        if !candidate.is_empty() {
            resolved = candidate;
        }
    }
    identifier("channel id", resolved, MAX_CHANNEL_CHARS)
}

fn pair_keys(resolved: &Resolved, policy: &Policy) -> (String, String) {
    let broadcast = &resolved.notification.broadcast;
    let (category, scheduled) = if broadcast.is_live_catchup() {
        (Category::LiveCatchup, None)
    } else {
        (
            Category::before_start(policy.minutes(), broadcast.minutes_until),
            Some(resolved.start),
        )
    };
    let room = resolved.notification.room_id.as_str();
    let notify = keys::claim(room, &resolved.stream_id, scheduled, category);
    let stream = broadcast.stream.as_ref();
    let logical = keys::Event {
        room_id: room,
        channel_id: &resolved.channel_id,
        stream_id: stream.map_or("", |stream| stream.id.as_str()),
        title: stream.map_or("", |stream| stream.title.as_str()),
    }
    .claim(scheduled, category);
    (notify, logical)
}

fn delivery_key(notification: &Notification) -> String {
    let event = Event::Broadcast(Box::new(notification.broadcast.clone()));
    dedupe_key(&notification.room_id, &event.key())
}

async fn claim<K: Kv + Hashes>(
    dedup: &Dedup<K>,
    resolved: &Resolved,
    policy: &Policy,
    outstanding: &Outstanding,
) -> Result<Option<Vec<String>>, Error> {
    let (notify, logical) = pair_keys(resolved, policy);
    let owner = delivery_key(&resolved.notification);
    if !dedup
        .claim_pair(&notify, &logical, &owner, outstanding)
        .await?
    {
        return Ok(None);
    }
    let mut pair = vec![notify, logical];
    match schedule_claim(dedup, resolved, &owner, outstanding).await {
        Ok(Some(schedule)) => {
            pair.extend(schedule);
            Ok(Some(pair))
        }
        outcome => {
            dedup
                .release(
                    &pair,
                    "failed to release claims after schedule change dedup skip",
                )
                .await;
            outstanding.forget(&pair);
            outcome.map(|_| None)
        }
    }
}

fn schedule_change(resolved: &Resolved) -> Option<(keys::Event<'_>, &str)> {
    let broadcast = &resolved.notification.broadcast;
    let stream = broadcast
        .stream
        .as_ref()
        .filter(|_| !broadcast.schedule_change_message.trim().is_empty())?;
    let event = keys::Event {
        room_id: &resolved.notification.room_id,
        channel_id: &resolved.channel_id,
        stream_id: &stream.id,
        title: &stream.title,
    };
    Some((event, &broadcast.schedule_change_previous_start))
}

async fn schedule_claim<K: Kv + Hashes>(
    dedup: &Dedup<K>,
    resolved: &Resolved,
    owner: &str,
    outstanding: &Outstanding,
) -> Result<Option<Vec<String>>, Error> {
    let Some((event, previous)) = schedule_change(resolved) else {
        return Ok(Some(Vec::new()));
    };
    Ok(dedup
        .claim_schedule_change(event, resolved.start, previous, owner, outstanding)
        .await?)
}

async fn prepare<K: Kv + Hashes>(
    dedup: Dedup<K>,
    policy: Arc<Policy>,
    resolved: Option<Resolved>,
    outstanding: Outstanding,
) -> Prepared {
    let Some(resolved) = resolved else {
        return Prepared::Skipped;
    };
    if let Err(error) = validate(&resolved.notification) {
        return Prepared::Failed(error);
    }
    match claim(&dedup, &resolved, &policy, &outstanding).await {
        Ok(Some(claim_keys)) => Prepared::Claimed(Box::new(Claimed {
            notification: resolved.notification,
            stream_id: resolved.stream_id,
            start: resolved.start,
            claim_keys,
        })),
        Ok(None) => Prepared::Skipped,
        Err(error) => Prepared::Failed(error),
    }
}

fn delivery(item: &Claimed) -> Delivery {
    Delivery {
        room_id: item.notification.room_id.clone(),
        event: Event::Broadcast(Box::new(item.notification.broadcast.clone())),
        context: DeliveryContext {
            users: item.notification.users.clone(),
        },
        claim_keys: item.claim_keys.clone(),
    }
}

fn expired(item: &Claimed, now: OffsetDateTime) -> bool {
    item.notification
        .broadcast
        .stream
        .as_ref()
        .is_some_and(|stream| is_upcoming(stream) && item.start <= now)
}

impl<K: Kv + Hashes> Notifier<K> {
    pub const fn new(dedup: Dedup<K>, publisher: Publisher, clock: Clock) -> Self {
        Self {
            dedup,
            publisher,
            clock,
        }
    }

    pub async fn drain(&self) {
        self.dedup.drain().await;
    }

    pub async fn reclaim(
        &self,
        notifications: &[Notification],
        policy: &Policy,
    ) -> Result<u64, Error> {
        let now = self.clock.now();
        let mut claims = Vec::new();
        for notification in notifications {
            let Some(resolved) = resolve(notification.clone(), now) else {
                continue;
            };
            if validate(&resolved.notification).is_err() {
                continue;
            }
            let owner = delivery_key(&resolved.notification);
            let pair = <[String; 2]>::from(pair_keys(&resolved, policy));
            let transition = match schedule_change(&resolved) {
                Some((event, previous)) => {
                    self.dedup
                        .schedule_change_keys(event, resolved.start, previous)
                        .await?
                }
                None => None,
            };
            claims.extend(
                pair.into_iter()
                    .chain(transition.into_iter().flatten())
                    .map(|key| (key, owner.clone())),
            );
        }
        let held = self.dedup.held(claims).await?;
        if held.is_empty() {
            return Ok(0);
        }
        let owners: Vec<String> = held
            .iter()
            .map(|(_, owner)| owner.clone())
            .collect::<HashSet<String>>()
            .into_iter()
            .collect();
        let delivered = self
            .publisher
            .delivered(&owners)
            .await
            .map_err(ledger_error("read deliveries of held alarm claims"))?;
        let orphaned: Vec<String> = held
            .into_iter()
            .filter(|(_, owner)| !delivered.contains(owner))
            .map(|(key, _)| key)
            .collect();
        if orphaned.is_empty() {
            return Ok(0);
        }
        Ok(self.dedup.discard(&orphaned).await?)
    }

    pub async fn send(
        &self,
        notifications: Vec<Notification>,
        policy: &Policy,
    ) -> (SendResult, Option<Error>) {
        let abandoned = ReleaseAbandoned {
            dedup: self.dedup.clone(),
            outstanding: Outstanding::default(),
        };
        let Batch {
            claimed,
            mut result,
            mut errors,
        } = self
            .prepare_all(notifications, policy, &abandoned.outstanding)
            .await;
        let now = self.clock.now();
        let (expired, active): (Vec<Claimed>, Vec<Claimed>) =
            claimed.into_iter().partition(|item| expired(item, now));
        result.skipped += expired.len();
        if !active.is_empty() {
            let published = self.publish(&active, &abandoned.outstanding).await;
            result.sent += published.0;
            if let Some(error) = published.1 {
                result.failed += active.len() - published.0;
                errors.push(error);
            }
        }
        let expired_keys: Vec<String> = expired
            .into_iter()
            .flat_map(|item| item.claim_keys)
            .collect();
        self.dedup
            .release(&expired_keys, "failed to release expired upcoming claims")
            .await;
        abandoned.settled();
        (result, Error::join(errors))
    }

    async fn prepare_all(
        &self,
        notifications: Vec<Notification>,
        policy: &Policy,
        outstanding: &Outstanding,
    ) -> Batch {
        let now = self.clock.now();
        let policy = Arc::new(policy.clone());
        let dedup = &self.dedup;
        let prepared = concurrently(PREPARE_CONCURRENCY, notifications, |notification| {
            let route = (notification.room_id.clone(), stream_label(&notification));
            let task = dedup.tracked(prepare(
                dedup.clone(),
                Arc::clone(&policy),
                resolve(notification, now),
                outstanding.clone(),
            ));
            async move { (route, task.await) }
        })
        .await;
        let mut batch = Batch {
            claimed: Vec::with_capacity(prepared.len()),
            result: SendResult::default(),
            errors: Vec::new(),
        };
        for ((room, stream), outcome) in prepared {
            match outcome {
                Prepared::Claimed(item) => batch.claimed.push(*item),
                Prepared::Skipped => batch.result.skipped += 1,
                Prepared::Failed(error) => {
                    batch.result.failed += 1;
                    tracing::warn!(room = %identifier_token(&room), stream_id = %stream, %error, "Alarm notification send failed");
                    batch.errors.push(error);
                }
            }
        }
        batch
    }

    async fn publish(
        &self,
        items: &[Claimed],
        outstanding: &Outstanding,
    ) -> (usize, Option<Error>) {
        let deliveries: Vec<Delivery> = items.iter().map(delivery).collect();
        let mut processed = 0;
        let committed = |published: &Publication| {
            for receipt in &published.receipts[processed..] {
                if receipt.outcome.accepted() || receipt.outcome == PublishOutcome::RejectedTerminal
                {
                    outstanding.forget(&items[receipt.ordinal].claim_keys);
                }
            }
            processed = published.receipts.len();
        };
        let (published, mut error) = match self
            .publisher
            .publish_committed(&deliveries, committed)
            .await
        {
            Ok(published) => (published, None),
            Err(mut failed) => (
                std::mem::take(&mut failed.published),
                Some(Error::Publish(failed)),
            ),
        };
        let mut receipts = published.receipts.into_iter().peekable();
        let mut marked = Marked::new();
        let mut accepted = 0;
        for (index, item) in items.iter().enumerate() {
            let outcome = receipts
                .next_if(|receipt| receipt.ordinal == index)
                .map(|receipt| receipt.outcome);
            if self.settle(item, outcome, &mut marked).await {
                accepted += 1;
            }
        }
        if accepted != items.len() && error.is_none() {
            error = Some(Error::NotAccepted);
        }
        (accepted, error)
    }

    async fn settle(
        &self,
        item: &Claimed,
        outcome: Option<PublishOutcome>,
        marked: &mut Marked,
    ) -> bool {
        match outcome {
            Some(outcome) if outcome.accepted() => {
                self.mark(item, marked).await;
                true
            }
            Some(PublishOutcome::RejectedTerminal) => false,
            _ => {
                self.dedup
                    .release(
                        &item.claim_keys,
                        "failed to release unaccepted publish claims",
                    )
                    .await;
                false
            }
        }
    }

    async fn mark(&self, item: &Claimed, marked: &mut Marked) {
        let broadcast = &item.notification.broadcast;
        let minutes = broadcast.minutes_until;
        if first_mark(marked, item, minutes)
            && let Err(error) = self
                .dedup
                .mark_notified(&item.stream_id, item.start, minutes)
                .await
        {
            tracing::warn!(stream_id = %item.stream_id, minutes_until = minutes, %error, "Failed to mark as notified after publish (non-fatal)");
        }
        let Some(stream) = broadcast.stream.as_ref() else {
            return;
        };
        let channel_id = resolved_channel(stream);
        let event = keys::Event {
            room_id: &item.notification.room_id,
            channel_id,
            stream_id: &stream.id,
            title: &stream.title,
        };
        if let Err(error) = self
            .dedup
            .mark_upcoming(event, item.start, self.clock.now())
            .await
        {
            tracing::warn!(room = %identifier_token(&item.notification.room_id), channel_id, %error, "Failed to mark upcoming event notified after publish (non-fatal)");
        }
    }
}

type Marked = HashMap<String, (OffsetDateTime, HashSet<i64>)>;

fn first_mark(marked: &mut Marked, item: &Claimed, minutes: i64) -> bool {
    let entry = marked
        .entry(item.stream_id.clone())
        .or_insert_with(|| (item.start, HashSet::new()));
    if entry.0 != item.start {
        *entry = (item.start, HashSet::new());
    }
    entry.1.insert(minutes)
}

fn stream_label(notification: &Notification) -> String {
    notification
        .broadcast
        .stream
        .as_ref()
        .map_or_else(String::new, |stream| stream.id.clone())
}
