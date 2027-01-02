use std::collections::{BTreeMap, HashMap};
use std::time::SystemTime;

use hololive_alarm_core::kv::{Hashes, Kv};
use hololive_alarm_core::ledger::{Candidate, CandidateOutcome, Notification};
use time::OffsetDateTime;

use super::Error;
use super::error::ledger_error;
use super::scan::{Shared, Streams};
use super::stream::is_past;

#[cfg(test)]
mod tests;

type Subscriptions = HashMap<(String, String), Vec<String>>;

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

impl<K: Kv + Hashes> Shared<K> {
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
