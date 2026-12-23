use std::collections::{BTreeMap, HashMap};
use std::sync::{MutexGuard, PoisonError};
use std::time::SystemTime;

use hololive_alarm_core::ledger::{self, Candidate, CandidateOutcome, Notification};
use hololive_alarm_youtube::kv::{Hashes, Kv};
use time::OffsetDateTime;

use super::scan::{Shared, Streams};
use super::{Error, is_past, ledger_error};

#[cfg(test)]
mod tests;

type Subscriptions = HashMap<(String, String), Vec<String>>;

#[derive(Clone, Debug)]
struct Batch {
    id: u64,
    evaluated_at: OffsetDateTime,
    notifications: Vec<Notification>,
}

#[derive(Debug, Default)]
pub struct Unstaged {
    next: u64,
    batches: HashMap<String, Batch>,
}

fn terminated(
    candidate: &Candidate,
    current: Option<&Streams>,
    now: OffsetDateTime,
) -> Option<CandidateOutcome> {
    let snapshot = candidate.notification.broadcast.stream.as_ref();
    let Some((snapshot, start)) = snapshot
        .and_then(|stream| stream.start_scheduled.map(|start| (stream, start.get())))
        .filter(|(_, start)| *start > now)
    else {
        return Some(CandidateOutcome::Expired);
    };
    let streams = current.and_then(|streams| streams.get(&candidate.channel_id));
    for stream in streams
        .into_iter()
        .flatten()
        .filter(|stream| stream.id == snapshot.id)
    {
        if stream.is_live() || is_past(stream) {
            return Some(CandidateOutcome::StreamEnded);
        }
        if stream
            .start_scheduled
            .is_some_and(|scheduled| scheduled.get() != start)
        {
            return Some(CandidateOutcome::ScheduleChanged);
        }
    }
    None
}

impl<K> Shared<K> {
    fn unstaged(&self) -> MutexGuard<'_, Unstaged> {
        self.unstaged.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn forget(&self, channel: &str, id: u64) {
        let mut unstaged = self.unstaged();
        if unstaged
            .batches
            .get(channel)
            .is_some_and(|batch| batch.id == id)
        {
            unstaged.batches.remove(channel);
        }
    }
}

impl<K: Kv + Hashes> Shared<K> {
    pub async fn stage(
        &self,
        channel: &str,
        now: OffsetDateTime,
        notifications: &[Notification],
    ) -> Result<(), Error> {
        let id = {
            let mut unstaged = self.unstaged();
            unstaged.next += 1;
            let id = unstaged.next;
            let batch = Batch {
                id,
                evaluated_at: now,
                notifications: notifications.to_vec(),
            };
            unstaged.batches.insert(channel.to_owned(), batch);
            id
        };
        let staged = self
            .ledger
            .stage_candidates(channel, SystemTime::from(now), notifications)
            .await;
        if matches!(staged, Ok(()) | Err(ledger::Error::Invalid(_))) {
            self.forget(channel, id);
        }
        staged.map_err(ledger_error(
            "stage selected candidates: stage upcoming channel",
        ))
    }

    pub async fn flush(&self) -> Result<(), Error> {
        let batches: Vec<(String, Batch)> = self
            .unstaged()
            .batches
            .iter()
            .map(|(channel, batch)| (channel.clone(), batch.clone()))
            .collect();
        for (channel, batch) in batches {
            self.ledger
                .stage_candidates(
                    &channel,
                    SystemTime::from(batch.evaluated_at),
                    &batch.notifications,
                )
                .await
                .map_err(ledger_error(
                    "flush unstaged upcoming: flush upcoming channel",
                ))?;
            self.forget(&channel, batch.id);
        }
        Ok(())
    }

    pub async fn recover(
        &self,
        current: Option<&Streams>,
        now: OffsetDateTime,
    ) -> Result<Vec<Notification>, Error> {
        let pending = self
            .ledger
            .pending_candidates(SystemTime::from(now))
            .await
            .map_err(ledger_error("recover upcoming candidates: load pending"))?;
        let mut finished: BTreeMap<CandidateOutcome, Vec<String>> = BTreeMap::new();
        let mut subscriptions = Subscriptions::new();
        let mut recovered = Vec::new();
        for candidate in pending {
            let reason = match terminated(&candidate, current, now) {
                Some(reason) => Some(reason),
                None => match self.unsubscribed(&candidate, &mut subscriptions).await {
                    Ok(reason) => reason,
                    Err(error) => return Err(self.abandon(error, &finished, now).await),
                },
            };
            match reason {
                Some(reason) => finished
                    .entry(reason)
                    .or_default()
                    .push(candidate.dedupe_key),
                None => recovered.push(candidate.notification),
            }
        }
        self.finish(&finished, now).await?;
        Ok(recovered)
    }

    async fn abandon(
        &self,
        error: Error,
        finished: &BTreeMap<CandidateOutcome, Vec<String>>,
        now: OffsetDateTime,
    ) -> Error {
        match self.finish(finished, now).await {
            Ok(()) => error,
            Err(finish) => Error::Joined(vec![error, finish]),
        }
    }

    async fn unsubscribed(
        &self,
        candidate: &Candidate,
        subscriptions: &mut Subscriptions,
    ) -> Result<Option<CandidateOutcome>, Error> {
        let Some(stream) = candidate.notification.broadcast.stream.as_ref() else {
            return Ok(Some(CandidateOutcome::Expired));
        };
        let key = (candidate.channel_id.clone(), stream.title.clone());
        if !subscriptions.contains_key(&key) {
            let rooms = self.subscribers.event_rooms(&key.0, &key.1).await?;
            subscriptions.insert(key.clone(), rooms);
        }
        let subscribed = subscriptions
            .get(&key)
            .is_some_and(|rooms| rooms.contains(&candidate.notification.room_id));
        Ok((!subscribed).then_some(CandidateOutcome::SubscriptionRemoved))
    }

    async fn finish(
        &self,
        finished: &BTreeMap<CandidateOutcome, Vec<String>>,
        now: OffsetDateTime,
    ) -> Result<(), Error> {
        for (outcome, keys) in finished {
            self.ledger
                .finish_candidates(*outcome, keys, SystemTime::from(now))
                .await
                .map_err(ledger_error(
                    "recover upcoming candidates: terminate pending",
                ))?;
        }
        Ok(())
    }
}
