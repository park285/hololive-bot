use std::collections::{HashMap, HashSet};

use hololive_shared::mekparkhost;
use hololive_shared::rfc3339::Timestamp;
use time::{Duration, OffsetDateTime};

use super::dedup::Hashes;
use super::scan::{Rooms, Shared, Streams};
use super::sessions::{Session, Settlements, Windows};
use super::{Error, channel_of, unique};
use crate::dispatch::payload::Stream;
use crate::kv::Kv;

#[cfg(test)]
mod tests;

const EVIDENCE_LOOKBACK: Duration = Duration::hours(24);
const GRACE_WINDOW: Duration = Duration::minutes(2);

#[derive(Debug, Default)]
struct Evidence {
    dispatched: HashSet<String>,
    notified: HashSet<String>,
    settled: Settlements,
    delivery_failed: bool,
}

impl Evidence {
    fn has_any(&self) -> bool {
        !self.dispatched.is_empty()
            || !self.notified.is_empty()
            || !self.settled.sent.is_empty()
            || !self.settled.failed.is_empty()
    }

    fn settled_rooms(self) -> Rooms {
        let mut rooms = self.settled.sent;
        for (stream, failed) in self.settled.failed {
            rooms.entry(stream).or_default().extend(failed);
        }
        rooms
    }
}

#[derive(Clone, Copy)]
pub struct Loaded<'a> {
    pub sessions: &'a [Session],
    pub streams: &'a Streams,
    pub rooms: &'a HashMap<String, Vec<String>>,
}

struct Proof<'a> {
    streams: &'a Streams,
    evidence: &'a Evidence,
    windows: &'a Windows,
}

fn kept<T: Default>(outcome: Result<T, Error>, errors: &mut Vec<Error>) -> T {
    outcome.unwrap_or_else(|error| {
        errors.push(error);
        T::default()
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Meta {
    stream_id: String,
    channel_id: String,
    observed_at: Option<OffsetDateTime>,
    rooms: Vec<String>,
}

fn since(
    stream: &Stream,
    first_seen: Option<OffsetDateTime>,
    now: OffsetDateTime,
) -> OffsetDateTime {
    let actual = stream
        .start_actual
        .filter(|start| !start.is_zero())
        .map(Timestamp::get)
        .filter(|start| *start < now);
    let anchor = actual
        .or_else(|| first_seen.filter(|seen| *seen < now))
        .unwrap_or(now);
    anchor - EVIDENCE_LOOKBACK
}

fn first_seen(sessions: &[Session]) -> HashMap<&str, OffsetDateTime> {
    let mut seen: HashMap<&str, OffsetDateTime> = HashMap::new();
    for session in sessions {
        if let Some(at) = session.first_seen.filter(|_| !session.stream.id.is_empty()) {
            seen.entry(session.stream.id.as_str())
                .and_modify(|earliest| *earliest = (*earliest).min(at))
                .or_insert(at);
        }
    }
    seen
}

fn windows(streams: &Streams, sessions: &[Session], now: OffsetDateTime) -> Windows {
    let seen = first_seen(sessions);
    let mut windows = Windows::new();
    for stream in streams
        .values()
        .flatten()
        .filter(|stream| stream.is_live() && !stream.id.is_empty())
    {
        let since = since(stream, seen.get(stream.id.as_str()).copied(), now);
        windows
            .entry(stream.id.clone())
            .and_modify(|earliest| *earliest = (*earliest).min(since))
            .or_insert(since);
    }
    windows
}

fn missing(rooms: &[String], accounted: &[Option<&HashSet<String>>]) -> usize {
    rooms
        .iter()
        .filter(|room| !accounted.iter().flatten().any(|set| set.contains(*room)))
        .count()
}

impl<K: Kv + Hashes> Shared<K> {
    pub async fn guardrail(&self, loaded: Loaded<'_>, now: OffsetDateTime) -> Rooms {
        let Loaded {
            sessions,
            streams,
            rooms,
        } = loaded;
        let windows = windows(streams, sessions, now);
        if windows.is_empty() {
            return Rooms::new();
        }
        let evidence = match self.evidence(&windows).await {
            Ok(evidence) => evidence,
            Err(error) => {
                self.metrics.guardrail("dispatch_check_error");
                tracing::warn!(%error, "YouTube live guardrail dispatch check failed");
                return Rooms::new();
            }
        };
        let proof = Proof {
            streams,
            evidence: &evidence,
            windows: &windows,
        };
        for meta in self.metas(sessions, rooms, now) {
            self.inspect(meta, &proof).await;
        }
        evidence.settled_rooms()
    }

    async fn inspect(&self, mut meta: Meta, proof: &Proof<'_>) {
        let stream = proof
            .streams
            .get(&meta.channel_id)
            .and_then(|listed| listed.iter().find(|stream| stream.id == meta.stream_id));
        if stream.is_some_and(|stream| !stream.is_live()) {
            return;
        }
        match self.guardrail_rooms(&meta, stream).await {
            Ok(rooms) if rooms.is_empty() => {}
            Ok(rooms) => {
                meta.rooms = rooms;
                let since = proof.windows.get(&meta.stream_id).copied();
                self.observe(&meta, proof.evidence, since);
            }
            Err(error) => {
                self.metrics.guardrail("dispatch_check_error");
                tracing::warn!(stream_id = %meta.stream_id, %error, "YouTube live guardrail subscriber check failed");
            }
        }
    }

    async fn guardrail_rooms(
        &self,
        meta: &Meta,
        stream: Option<&Stream>,
    ) -> Result<Vec<String>, Error> {
        if !mekparkhost::supports_hosts(&meta.channel_id) {
            return Ok(meta.rooms.clone());
        }
        let stream = stream.ok_or(Error::Identity {
            field: "member subscription guardrail stream",
            problem: "is missing",
        })?;
        self.subscribers
            .event_rooms(&meta.channel_id, &stream.title)
            .await
    }

    async fn evidence(&self, windows: &Windows) -> Result<Evidence, Error> {
        let dispatched = self.sessions.dispatched(windows).await;
        let settled = self.sessions.settled(windows).await;
        if let Err(error) = &settled {
            self.metrics.guardrail("delivery_check_error");
            tracing::warn!(%error, "YouTube live guardrail delivery check failed");
        }
        let ids: Vec<String> = windows.keys().cloned().collect();
        let notified = self
            .dedup
            .recently_notified(&ids)
            .await
            .map_err(Error::from);
        let mut errors = Vec::new();
        let evidence = Evidence {
            delivery_failed: settled.is_err(),
            dispatched: kept(dispatched, &mut errors),
            settled: kept(settled, &mut errors),
            notified: kept(notified, &mut errors),
        };
        match Error::join(errors) {
            Some(error) if !evidence.has_any() => Err(error),
            _ => Ok(evidence),
        }
    }

    fn metas(
        &self,
        sessions: &[Session],
        rooms: &HashMap<String, Vec<String>>,
        now: OffsetDateTime,
    ) -> Vec<Meta> {
        let mut seen = HashSet::new();
        let mut metas = Vec::new();
        for session in sessions {
            let stream = &session.stream;
            if !stream.is_live() || stream.id.is_empty() {
                continue;
            }
            let observed = session.first_seen.or(session.observed_at);
            if observed.is_none_or(|at| now - at < GRACE_WINDOW) {
                self.metrics.guardrail("pending_grace");
                continue;
            }
            let channel = channel_of(stream);
            let Some(subscribers) = rooms.get(channel).filter(|listed| {
                !listed.is_empty() && !channel.is_empty() && !seen.contains(&stream.id)
            }) else {
                continue;
            };
            seen.insert(stream.id.clone());
            metas.push(Meta {
                stream_id: stream.id.clone(),
                channel_id: channel.to_owned(),
                observed_at: session.observed_at,
                rooms: unique(subscribers.iter().cloned()),
            });
        }
        metas
    }

    fn observe(&self, meta: &Meta, evidence: &Evidence, since: Option<OffsetDateTime>) {
        let sent = evidence.settled.sent.get(&meta.stream_id);
        let failed = evidence.settled.failed.get(&meta.stream_id);
        if missing(&meta.rooms, &[sent, failed]) == 0 {
            let result = if missing(&meta.rooms, &[sent]) > 0 {
                "terminal_delivery"
            } else {
                "has_recent_delivery"
            };
            self.metrics.guardrail(result);
            return;
        }
        if sent.is_some_and(|sent| !sent.is_empty()) {
            self.metrics.guardrail("partial_recent_delivery");
            tracing::warn!(stream_id = %meta.stream_id, channel_id = %meta.channel_id, observed_at = ?meta.observed_at, dispatch_since = ?since, subscriber_rooms = meta.rooms.len(), sent_rooms = sent.map_or(0, HashSet::len), missing_rooms = missing(&meta.rooms, &[sent, failed]), "alarm.youtube.live_guardrail.partial_delivery");
            return;
        }
        let dispatched = evidence.dispatched.contains(&meta.stream_id);
        let notified = evidence.notified.contains(&meta.stream_id);
        let (result, warning) = match (evidence.delivery_failed, dispatched, notified) {
            (true, true, _) => ("has_recent_dispatch", None),
            (false, true, _) => (
                "missing_recent_delivery",
                Some("alarm.youtube.live_guardrail.missing_delivery"),
            ),
            (_, false, true) => ("has_recent_notified", None),
            (_, false, false) => (
                "missing_recent_dispatch",
                Some("alarm.youtube.live_guardrail.missing_dispatch"),
            ),
        };
        self.metrics.guardrail(result);
        if let Some(warning) = warning {
            tracing::warn!(stream_id = %meta.stream_id, channel_id = %meta.channel_id, observed_at = ?meta.observed_at, dispatch_since = ?since, subscriber_rooms = meta.rooms.len(), "{warning}");
        }
    }
}
