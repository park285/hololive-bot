use std::collections::{BTreeMap, HashSet};
use std::time::SystemTime;

use hololive_db::postgres::{Json, Querier, Row, Statement};
use hololive_model::contracts::alarm::AlarmKind;
use hololive_shared::rfc3339::Timestamp;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::{Error, Invalid, Status, Store, column};
use crate::identity::dedupe_key;
use crate::payload::{Broadcast, Channel, Event, Stream};

pub const UPCOMING_LIMIT: u16 = 1000;
const UPCOMING_STATUS: &str = "upcoming";

const STAGE: Statement = Statement::asset(include_str!("queries/upcoming_candidates_stage.sql"));
const PENDING: Statement =
    Statement::asset(include_str!("queries/upcoming_candidates_pending.sql"));
const APPLY: Statement = Statement::asset(include_str!("queries/upcoming_candidates_apply.sql"));
const CLEANUP: Statement =
    Statement::asset(include_str!("queries/upcoming_candidates_cleanup.sql"));

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CandidateOutcome {
    Pending,
    Accepted,
    RejectedCollision,
    RejectedTerminal,
    Expired,
    ScheduleChanged,
    StreamEnded,
    SubscriptionRemoved,
}

impl CandidateOutcome {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::RejectedCollision => "rejected_collision",
            Self::RejectedTerminal => "rejected_terminal",
            Self::Expired => "expired",
            Self::ScheduleChanged => "schedule_changed",
            Self::StreamEnded => "stream_ended",
            Self::SubscriptionRemoved => "subscription_removed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    pub room_id: String,
    pub users: Vec<String>,
    pub broadcast: Broadcast,
}

#[derive(Debug, Serialize)]
struct NotificationOut<'a> {
    alarm_type: AlarmKind,
    room_id: &'a str,
    channel: Option<&'a Channel>,
    stream: Option<&'a Stream>,
    minutes_until: i64,
    users: &'a [String],
    #[serde(skip_serializing_if = "str::is_empty")]
    schedule_change_message: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    schedule_change_previous_start: &'a str,
}

#[derive(Deserialize)]
struct NotificationIn {
    alarm_type: Option<AlarmKind>,
    #[serde(default)]
    room_id: String,
    channel: Option<Channel>,
    stream: Option<Stream>,
    #[serde(default)]
    minutes_until: i64,
    users: Option<Vec<String>>,
    #[serde(default)]
    schedule_change_message: String,
    #[serde(default)]
    schedule_change_previous_start: String,
}

impl Serialize for Notification {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let broadcast = &self.broadcast;
        NotificationOut {
            alarm_type: AlarmKind::Live,
            room_id: &self.room_id,
            channel: broadcast.channel.as_ref(),
            stream: broadcast.stream.as_ref(),
            minutes_until: broadcast.minutes_until,
            users: &self.users,
            schedule_change_message: &broadcast.schedule_change_message,
            schedule_change_previous_start: &broadcast.schedule_change_previous_start,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Notification {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = NotificationIn::deserialize(deserializer)?;
        if wire.alarm_type != Some(AlarmKind::Live) {
            return Err(D::Error::custom(
                "upcoming candidate is not a LIVE notification",
            ));
        }
        Ok(Self {
            room_id: wire.room_id,
            users: wire.users.unwrap_or_default(),
            broadcast: Broadcast {
                channel: wire.channel,
                stream: wire.stream,
                minutes_until: wire.minutes_until,
                schedule_change_message: wire.schedule_change_message,
                schedule_change_previous_start: wire.schedule_change_previous_start,
            },
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub dedupe_key: String,
    pub channel_id: String,
    pub notification: Notification,
}

#[derive(Debug, Serialize)]
struct StageRow<'a> {
    dedupe_key: String,
    event_key: String,
    payload_hash: String,
    stream_id: String,
    room_id: &'a str,
    scheduled_at: Timestamp,
    notification: &'a Notification,
}

fn stage_row<'a>(
    channel_id: &str,
    notification: &'a Notification,
) -> Result<Option<StageRow<'a>>, Error> {
    let Some(scheduled_at) = notification
        .broadcast
        .stream
        .as_ref()
        .filter(|stream| stream.status == UPCOMING_STATUS)
        .and_then(|stream| stream.start_scheduled)
    else {
        return Ok(None);
    };
    let event = Event::Broadcast(Box::new(notification.broadcast.clone()));
    if event.channel_id() != channel_id {
        return Err(Invalid::ChannelMismatch.into());
    }
    let event_key = event.key();
    Ok(Some(StageRow {
        dedupe_key: dedupe_key(&notification.room_id, &event_key),
        event_key,
        payload_hash: event.payload().hash,
        stream_id: event.stream_id().to_owned(),
        room_id: &notification.room_id,
        scheduled_at,
        notification,
    }))
}

struct Facts {
    payload_hash: String,
    event_payload_hash: Option<String>,
    delivery_status: Option<String>,
    scheduled_at: SystemTime,
    selected_at: SystemTime,
    live_status: Option<String>,
    status_observed_at: Option<SystemTime>,
    schedule_observed_at: Option<SystemTime>,
    live_scheduled_at: Option<SystemTime>,
}

impl Facts {
    fn read(row: &Row) -> Result<Self, Error> {
        Ok(Self {
            payload_hash: column(row, 3)?,
            event_payload_hash: column(row, 4)?,
            delivery_status: column(row, 5)?,
            scheduled_at: column(row, 6)?,
            selected_at: column(row, 7)?,
            live_status: column(row, 8)?,
            status_observed_at: column(row, 9)?,
            schedule_observed_at: column(row, 10)?,
            live_scheduled_at: column(row, 11)?,
        })
    }

    fn outcome(&self, now: SystemTime) -> CandidateOutcome {
        if self
            .event_payload_hash
            .as_ref()
            .is_some_and(|hash| *hash != self.payload_hash)
        {
            return CandidateOutcome::RejectedCollision;
        }
        if let Some(label) = &self.delivery_status {
            return match label.parse::<Status>() {
                Ok(status) if !status.is_terminal() => CandidateOutcome::Accepted,
                _ => CandidateOutcome::RejectedTerminal,
            };
        }
        if self.scheduled_at <= now {
            return CandidateOutcome::Expired;
        }
        let observed_after = |at: Option<SystemTime>| at.is_some_and(|at| at > self.selected_at);
        if observed_after(self.status_observed_at)
            && matches!(self.live_status.as_deref(), Some("LIVE" | "ENDED"))
        {
            return CandidateOutcome::StreamEnded;
        }
        if observed_after(self.schedule_observed_at)
            && self
                .live_scheduled_at
                .is_some_and(|at| at != self.scheduled_at)
        {
            return CandidateOutcome::ScheduleChanged;
        }
        CandidateOutcome::Pending
    }
}

type Evaluated<'a> = (BTreeMap<CandidateOutcome, Vec<String>>, Vec<&'a Row>);

fn evaluate(rows: &[Row], now: SystemTime) -> Result<Evaluated<'_>, Error> {
    let mut outcomes: BTreeMap<CandidateOutcome, Vec<String>> = BTreeMap::new();
    let mut pending = Vec::new();
    for row in rows {
        let outcome = Facts::read(row)?.outcome(now);
        outcomes.entry(outcome).or_default().push(column(row, 0)?);
        if outcome == CandidateOutcome::Pending {
            pending.push(row);
        }
    }
    Ok((outcomes, pending))
}

fn candidate(row: &Row) -> Result<Candidate, Error> {
    let raw: Value = column(row, 2)?;
    let notification = Notification::deserialize(raw)
        .map_err(|error| Error::Inconsistent(format!("decode upcoming candidate: {error}")))?;
    Ok(Candidate {
        dedupe_key: column(row, 0)?,
        channel_id: column(row, 1)?,
        notification,
    })
}

async fn apply(
    querier: &impl Querier,
    outcome: CandidateOutcome,
    keys: &[String],
    now: SystemTime,
) -> Result<(), Error> {
    let terminal_at = (outcome != CandidateOutcome::Pending).then_some(now);
    querier
        .execute(&APPLY, &[&keys, &outcome.label(), &terminal_at, &now])
        .await?;
    Ok(())
}

pub(super) async fn cleanup(querier: &impl Querier, days: i32, max: i64) -> Result<u64, Error> {
    if days <= 0 || max <= 0 {
        return Err(Invalid::Limit.into());
    }
    Ok(querier.execute(&CLEANUP, &[&days, &max]).await?)
}

impl Store {
    pub async fn stage_candidates(
        &self,
        channel_id: &str,
        now: SystemTime,
        notifications: &[Notification],
    ) -> Result<(), Error> {
        let mut selected: HashSet<String> = HashSet::new();
        let mut rows = Vec::new();
        for notification in notifications {
            if let Some(row) = stage_row(channel_id, notification)?
                && selected.insert(row.dedupe_key.clone())
            {
                rows.push(row);
            }
        }
        if rows.is_empty() {
            return Ok(());
        }
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        for chunk in rows.chunks(usize::from(UPCOMING_LIMIT)) {
            tx.execute(&STAGE, &[&Json(chunk), &channel_id, &now])
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn pending_candidates(&self, now: SystemTime) -> Result<Vec<Candidate>, Error> {
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        let rows = tx.query(&PENDING, &[&i64::from(UPCOMING_LIMIT)]).await?;
        let (outcomes, pending) = evaluate(&rows, now)?;
        for (outcome, keys) in &outcomes {
            apply(&tx, *outcome, keys, now).await?;
        }
        tx.commit().await?;
        pending.into_iter().map(candidate).collect()
    }

    pub async fn finish_candidates(
        &self,
        outcome: CandidateOutcome,
        keys: &[String],
        now: SystemTime,
    ) -> Result<(), Error> {
        if outcome == CandidateOutcome::Pending {
            return Err(Invalid::PendingOutcome.into());
        }
        if keys.is_empty() {
            return Ok(());
        }
        apply(&self.lease().await?, outcome, keys, now).await
    }
}
