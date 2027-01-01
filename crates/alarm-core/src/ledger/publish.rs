use std::collections::{HashMap, HashSet};

use hololive_db::postgres::{Json, Querier, SqlState, Statement};
use serde::Serialize;
use serde_json::Value;

use super::{
    connection::Store,
    error::{Error, Invalid},
    model::Status,
    rows::column,
};
use crate::identity::{dedupe_key, send_units};
use crate::payload::{DeliveryContext, Event};

pub const PUBLISH_CHUNK: usize = 1000;

const DELIVERED: Statement = Statement::asset(include_str!("queries/delivered_dedupe_keys.sql"));
const LOAD_EXISTING: Statement =
    Statement::asset(include_str!("queries/load_existing_event_rows.sql"));
const INSERT_EVENTS: Statement = Statement::asset(include_str!("queries/insert_event_batch.sql"));
const RECORD_COLLISIONS: Statement =
    Statement::asset(include_str!("queries/record_event_collisions.sql"));
const ENSURE_UNITS: Statement = Statement::asset(include_str!("queries/ensure_send_units.sql"));
const INSERT_DELIVERIES: Statement =
    Statement::asset(include_str!("queries/insert_delivery_batch.sql"));
const RECEIPTS: Statement =
    Statement::asset(include_str!("queries/repository_publish_receipts.sql"));

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub room_id: String,
    pub event: Event,
    pub context: DeliveryContext,
    pub claim_keys: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum PublishOutcome {
    Inserted,
    DuplicateActive,
    DuplicateSent,
    RejectedCollision,
    RejectedTerminal,
}

impl PublishOutcome {
    pub const fn accepted(self) -> bool {
        matches!(
            self,
            Self::Inserted | Self::DuplicateActive | Self::DuplicateSent
        )
    }

    const fn classify(collision: bool, inserted: bool, status: Option<Status>) -> Self {
        match (collision, inserted, status) {
            (true, _, _) => Self::RejectedCollision,
            (false, true, _) => Self::Inserted,
            (false, false, Some(Status::Sent)) => Self::DuplicateSent,
            (false, false, Some(status)) if status.is_terminal() => Self::RejectedTerminal,
            _ => Self::DuplicateActive,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub ordinal: usize,
    pub dedupe_key: String,
    pub outcome: PublishOutcome,
    pub status: Option<Status>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PublishCounts {
    pub inserted_events: usize,
    pub duplicate_events: usize,
    pub hash_conflict_events: usize,
    pub requested_deliveries: usize,
    pub processed_deliveries: usize,
    pub inserted_deliveries: usize,
    pub paused_room_deliveries: usize,
    pub duplicate_deliveries: usize,
}

impl PublishCounts {
    const fn add(&mut self, other: &Self) {
        self.inserted_events += other.inserted_events;
        self.duplicate_events += other.duplicate_events;
        self.hash_conflict_events += other.hash_conflict_events;
        self.requested_deliveries += other.requested_deliveries;
        self.processed_deliveries += other.processed_deliveries;
        self.inserted_deliveries += other.inserted_deliveries;
        self.paused_room_deliveries += other.paused_room_deliveries;
        self.duplicate_deliveries += other.duplicate_deliveries;
    }

    fn settle(&mut self, receipts: &[Receipt]) {
        self.processed_deliveries = receipts.len();
        self.duplicate_deliveries = 0;
        for receipt in receipts {
            match receipt.outcome {
                PublishOutcome::Inserted | PublishOutcome::RejectedCollision => {}
                PublishOutcome::DuplicateActive
                | PublishOutcome::DuplicateSent
                | PublishOutcome::RejectedTerminal => self.duplicate_deliveries += 1,
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Publication {
    pub receipts: Vec<Receipt>,
    pub counts: PublishCounts,
}

impl Publication {
    fn requested(deliveries: usize) -> Self {
        Self {
            receipts: Vec::new(),
            counts: PublishCounts {
                requested_deliveries: deliveries,
                ..PublishCounts::default()
            },
        }
    }

    pub(super) fn absorb(&mut self, chunk: Self, offset: usize) {
        self.counts.add(&chunk.counts);
        self.receipts
            .extend(chunk.receipts.into_iter().map(|receipt| Receipt {
                ordinal: receipt.ordinal + offset,
                ..receipt
            }));
    }
}

#[derive(Debug, thiserror::Error)]
#[error("publish alarm dispatch batch: {cause}")]
pub struct PublishError {
    pub published: Publication,
    #[source]
    pub cause: Error,
}

#[derive(Clone, Debug, Serialize)]
struct EventRow {
    event_key: String,
    payload_hash: String,
    alarm_type: &'static str,
    channel_id: String,
    stream_id: String,
    category: String,
    payload: Value,
}

#[derive(Clone, Debug)]
struct Collision {
    event: EventRow,
    existing_event_id: i64,
    existing_hash: String,
}

#[derive(Debug, Serialize)]
struct CollisionRow<'a> {
    existing_event_id: Option<i64>,
    event_key: &'a str,
    existing_payload_hash: &'a str,
    incoming_payload_hash: &'a str,
    alarm_type: &'a str,
    channel_id: &'a str,
    stream_id: &'a str,
    category: &'a str,
    payload: &'a Value,
}

#[derive(Debug)]
struct DeliveryRow<'a> {
    source: &'a Delivery,
    event_key: String,
    payload_hash: String,
    dedupe_key: String,
    group_key: String,
}

#[derive(Debug, Serialize)]
struct DeliveryBatchRow<'a> {
    event_id: i64,
    room_id: &'a str,
    dedupe_key: &'a str,
    claim_keys: &'a [String],
    delivery_context: &'a DeliveryContext,
    dispatch_group_key: &'a str,
    send_unit_key: &'a str,
    client_request_id: &'a str,
}

#[derive(Debug, Serialize)]
struct ReceiptInput<'a> {
    ordinal: usize,
    event_key: &'a str,
    payload_hash: &'a str,
    dedupe_key: &'a str,
}

#[derive(Debug)]
struct Batch<'a> {
    events: Vec<EventRow>,
    deliveries: Vec<DeliveryRow<'a>>,
    first_occurrences: Vec<usize>,
    collisions: Vec<Collision>,
    counts: PublishCounts,
}

fn ledger_rows(ordinal: usize, delivery: &Delivery) -> Result<(EventRow, DeliveryRow<'_>), Error> {
    let payload = delivery.event.payload();
    let canonical = match &delivery.event {
        Event::Broadcast(broadcast) => broadcast
            .stream
            .as_ref()
            .is_some_and(|stream| !stream.id.is_empty()),
        _ => !delivery.room_id.is_empty() && Event::decode(&payload.json).is_ok(),
    };
    if !canonical {
        return Err(Invalid::Event { ordinal }.into());
    }
    let key = delivery.event.key();
    let room = &delivery.room_id;
    let event = EventRow {
        event_key: key.clone(),
        payload_hash: payload.hash.clone(),
        alarm_type: delivery.event.alarm().into_str(),
        channel_id: delivery.event.channel_id().to_owned(),
        stream_id: delivery.event.stream_id().to_owned(),
        category: delivery.event.category(),
        payload: serde_json::from_slice(&payload.json)
            .map_err(|error| Error::Inconsistent(format!("event payload: {error}")))?,
    };
    let row = DeliveryRow {
        dedupe_key: dedupe_key(room, &key),
        group_key: delivery.event.group_key(room),
        event_key: key,
        payload_hash: payload.hash,
        source: delivery,
    };
    Ok((event, row))
}

fn prepare(deliveries: &[Delivery]) -> Result<Batch<'_>, Error> {
    let mut batch = Batch {
        events: Vec::new(),
        deliveries: Vec::with_capacity(deliveries.len()),
        first_occurrences: Vec::with_capacity(deliveries.len()),
        collisions: Vec::new(),
        counts: PublishCounts {
            requested_deliveries: deliveries.len(),
            ..PublishCounts::default()
        },
    };
    let mut events: HashMap<String, usize> = HashMap::new();
    for (ordinal, delivery) in deliveries.iter().enumerate() {
        let (event, row) = ledger_rows(ordinal, delivery)?;
        match events.get(&event.event_key) {
            Some(&index) if batch.events[index].payload_hash != event.payload_hash => {
                batch.counts.hash_conflict_events += 1;
                batch.collisions.push(Collision {
                    existing_event_id: 0,
                    existing_hash: batch.events[index].payload_hash.clone(),
                    event,
                });
            }
            Some(_) => {}
            None => {
                events.insert(event.event_key.clone(), batch.events.len());
                batch.events.push(event);
            }
        }
        batch.deliveries.push(row);
    }
    let mut seen = HashSet::with_capacity(deliveries.len());
    for (ordinal, row) in batch.deliveries.iter().enumerate() {
        if seen.insert((&row.dedupe_key, &row.payload_hash)) {
            batch.first_occurrences.push(ordinal);
        }
    }
    Ok(batch)
}

type Existing = HashMap<String, (i64, String)>;

async fn load_existing(querier: &impl Querier, events: &[&EventRow]) -> Result<Existing, Error> {
    if events.is_empty() {
        return Ok(HashMap::new());
    }
    let keys: Vec<&str> = events
        .iter()
        .map(|event| event.event_key.as_str())
        .collect();
    querier
        .query(&LOAD_EXISTING, &[&keys])
        .await?
        .iter()
        .map(|row| Ok((column(row, 1)?, (column(row, 0)?, column(row, 2)?))))
        .collect()
}

struct Resolved<'a> {
    pending: Vec<&'a EventRow>,
    ids: HashMap<String, i64>,
    collisions: Vec<Collision>,
}

fn classify<'a>(events: &[&'a EventRow], existing: &Existing) -> Resolved<'a> {
    let mut resolved = Resolved {
        pending: Vec::new(),
        ids: HashMap::new(),
        collisions: Vec::new(),
    };
    for event in events {
        let Some((id, hash)) = existing.get(&event.event_key) else {
            resolved.pending.push(event);
            continue;
        };
        resolved.ids.insert(event.event_key.clone(), *id);
        if *hash != event.payload_hash {
            resolved.collisions.push(Collision {
                event: (*event).clone(),
                existing_event_id: *id,
                existing_hash: hash.clone(),
            });
        }
    }
    resolved
}

async fn insert_events(
    querier: &impl Querier,
    events: &[&EventRow],
) -> Result<HashMap<String, i64>, Error> {
    if events.is_empty() {
        return Ok(HashMap::new());
    }
    querier
        .query(&INSERT_EVENTS, &[&Json(events)])
        .await?
        .iter()
        .map(|row| Ok((column(row, 1)?, column(row, 0)?)))
        .collect()
}

async fn resolve_events(
    querier: &impl Querier,
    events: &[EventRow],
    counts: &mut PublishCounts,
) -> Result<(HashMap<String, i64>, Vec<Collision>), Error> {
    let all: Vec<&EventRow> = events.iter().collect();
    let mut resolved = classify(&all, &load_existing(querier, &all).await?);
    let inserted = insert_events(querier, &resolved.pending).await?;
    let missing: Vec<&EventRow> = resolved
        .pending
        .iter()
        .copied()
        .filter(|event| !inserted.contains_key(&event.event_key))
        .collect();
    if !missing.is_empty() {
        let concurrent = classify(&missing, &load_existing(querier, &missing).await?);
        if !concurrent.pending.is_empty() {
            return Err(Error::Inconsistent(format!(
                "insert dispatch events: found {} of {} inserted rows",
                inserted.len(),
                resolved.pending.len()
            )));
        }
        resolved.ids.extend(concurrent.ids);
        resolved.collisions.extend(concurrent.collisions);
    }
    counts.inserted_events = inserted.len();
    counts.duplicate_events = events.len() - inserted.len() - resolved.collisions.len();
    counts.hash_conflict_events += resolved.collisions.len();
    resolved.ids.extend(inserted);
    Ok((resolved.ids, resolved.collisions))
}

fn winners(events: &[EventRow], collisions: &[Collision]) -> HashMap<String, String> {
    events
        .iter()
        .map(|event| (event.event_key.clone(), event.payload_hash.clone()))
        .chain(collisions.iter().map(|collision| {
            (
                collision.event.event_key.clone(),
                collision.existing_hash.clone(),
            )
        }))
        .collect()
}

fn settle_collisions(
    collisions: Vec<Collision>,
    ids: &HashMap<String, i64>,
    winners: &HashMap<String, String>,
    counts: &mut PublishCounts,
) -> Vec<Collision> {
    collisions
        .into_iter()
        .filter_map(|mut collision| {
            let winner = winners
                .get(&collision.event.event_key)
                .cloned()
                .unwrap_or_default();
            if collision.event.payload_hash == winner {
                counts.hash_conflict_events -= 1;
                return None;
            }
            collision.existing_event_id = ids.get(&collision.event.event_key).copied().unwrap_or(0);
            collision.existing_hash = winner;
            Some(collision)
        })
        .collect()
}

fn accepted_deliveries<'a>(
    batch: &'a Batch<'a>,
    ids: &HashMap<String, i64>,
    winners: &HashMap<String, String>,
) -> Result<Vec<(i64, &'a DeliveryRow<'a>)>, Error> {
    let mut accepted = Vec::with_capacity(batch.first_occurrences.len());
    for &ordinal in &batch.first_occurrences {
        let delivery = &batch.deliveries[ordinal];
        let id = ids.get(&delivery.event_key).copied().unwrap_or(0);
        let winner = winners.get(&delivery.event_key);
        let Some(winner) = winner.filter(|winner| id > 0 && !winner.is_empty()) else {
            return Err(Error::Inconsistent(
                "bind delivery payload identity: delivery event identity is unresolved".to_owned(),
            ));
        };
        if *winner == delivery.payload_hash {
            accepted.push((id, delivery));
        }
    }
    Ok(accepted)
}

async fn insert_deliveries(
    querier: &impl Querier,
    accepted: &[(i64, &DeliveryRow<'_>)],
    counts: &mut PublishCounts,
) -> Result<HashSet<String>, Error> {
    if accepted.is_empty() {
        return Ok(HashSet::new());
    }
    let pairs: Vec<(&str, &str)> = accepted
        .iter()
        .map(|(_, row)| (row.group_key.as_str(), row.dedupe_key.as_str()))
        .collect();
    let mut units = vec![("", ""); accepted.len()];
    let assigned = send_units(&pairs);
    for unit in &assigned {
        for &member in &unit.members {
            units[member] = (unit.key.as_str(), unit.client_request_id.as_str());
        }
    }
    let rows: Vec<DeliveryBatchRow<'_>> = accepted
        .iter()
        .zip(&units)
        .map(
            |((event_id, row), (unit_key, request_id))| DeliveryBatchRow {
                event_id: *event_id,
                room_id: &row.source.room_id,
                dedupe_key: &row.dedupe_key,
                claim_keys: &row.source.claim_keys,
                delivery_context: &row.source.context,
                dispatch_group_key: &row.group_key,
                send_unit_key: unit_key,
                client_request_id: request_id,
            },
        )
        .collect();
    querier.execute(&ENSURE_UNITS, &[&Json(&rows)]).await?;
    let row = querier
        .query_one(&INSERT_DELIVERIES, &[&Json(&rows)])
        .await?;
    let selected: i64 = column(&row, 0)?;
    let inserted: Vec<String> = column(&row, 1)?;
    let paused: i64 = column(&row, 2)?;
    if usize::try_from(selected).ok() != Some(accepted.len()) {
        return Err(Error::Inconsistent(format!(
            "insert dispatch deliveries: selected {selected} of {} rows",
            accepted.len()
        )));
    }
    counts.inserted_deliveries = inserted.len();
    counts.paused_room_deliveries = usize::try_from(paused).unwrap_or_default();
    Ok(inserted.into_iter().collect())
}

async fn load_receipts(
    querier: &impl Querier,
    identities: &[DeliveryRow<'_>],
    mut inserted: HashSet<String>,
) -> Result<Vec<Receipt>, Error> {
    let inputs: Vec<ReceiptInput<'_>> = identities
        .iter()
        .enumerate()
        .map(|(ordinal, row)| ReceiptInput {
            ordinal,
            event_key: &row.event_key,
            payload_hash: &row.payload_hash,
            dedupe_key: &row.dedupe_key,
        })
        .collect();
    let rows = querier.query(&RECEIPTS, &[&Json(&inputs)]).await?;
    rows.iter()
        .map(|row| {
            let ordinal: i32 = column(row, 0)?;
            let dedupe_key: String = column(row, 1)?;
            let collision: bool = column(row, 2)?;
            let label: String = column(row, 3)?;
            let status = match label.as_str() {
                "" => None,
                known => Some(known.parse().map_err(|_| {
                    Error::Inconsistent(format!("unknown delivery status {known:?}"))
                })?),
            };
            let newly_inserted = !collision && inserted.remove(&dedupe_key);
            let outcome = PublishOutcome::classify(collision, newly_inserted, status);
            Ok(Receipt {
                ordinal: usize::try_from(ordinal).map_err(|_| {
                    Error::Inconsistent(format!("negative receipt ordinal {ordinal}"))
                })?,
                dedupe_key,
                outcome,
                status,
            })
        })
        .collect()
}

async fn record_collisions(querier: &impl Querier, collisions: &[Collision]) -> Result<(), Error> {
    let mut seen = HashSet::new();
    let rows: Vec<CollisionRow<'_>> = collisions
        .iter()
        .filter(|collision| {
            seen.insert((&collision.event.event_key, &collision.event.payload_hash))
        })
        .map(|collision| CollisionRow {
            existing_event_id: Some(collision.existing_event_id).filter(|id| *id > 0),
            event_key: &collision.event.event_key,
            existing_payload_hash: &collision.existing_hash,
            incoming_payload_hash: &collision.event.payload_hash,
            alarm_type: collision.event.alarm_type,
            channel_id: &collision.event.channel_id,
            stream_id: &collision.event.stream_id,
            category: &collision.event.category,
            payload: &collision.event.payload,
        })
        .collect();
    if !rows.is_empty() {
        querier.execute(&RECORD_COLLISIONS, &[&Json(&rows)]).await?;
    }
    Ok(())
}

async fn write(
    querier: &impl Querier,
    batch: &Batch<'_>,
    counts: &mut PublishCounts,
) -> Result<Vec<Receipt>, Error> {
    let (ids, collisions) = resolve_events(querier, &batch.events, counts).await?;
    let winners = winners(&batch.events, &collisions);
    let collisions = batch.collisions.iter().cloned().chain(collisions).collect();
    let collisions = settle_collisions(collisions, &ids, &winners, counts);
    let accepted = accepted_deliveries(batch, &ids, &winners)?;
    let inserted = insert_deliveries(querier, &accepted, counts).await?;
    let receipts = load_receipts(querier, &batch.deliveries, inserted).await?;
    if receipts.len() != batch.deliveries.len() {
        return Err(Error::Inconsistent(format!(
            "load publish receipts: resolved {} of {} inputs",
            receipts.len(),
            batch.deliveries.len()
        )));
    }
    record_collisions(querier, &collisions).await?;
    Ok(receipts)
}

fn deadlocked(error: &PublishError) -> bool {
    matches!(&error.cause, Error::Db(db) if db.code() == Some(&SqlState::T_R_DEADLOCK_DETECTED))
}

impl Store {
    pub async fn delivered(&self, dedupe_keys: &[String]) -> Result<HashSet<String>, Error> {
        if dedupe_keys.is_empty() {
            return Ok(HashSet::new());
        }
        let rows = self
            .lease()
            .await?
            .query(&DELIVERED, &[&dedupe_keys])
            .await?;
        rows.iter().map(|row| column(row, 0)).collect()
    }

    pub async fn publish(&self, deliveries: &[Delivery]) -> Result<Publication, Box<PublishError>> {
        if deliveries.is_empty() {
            return Ok(Publication::default());
        }
        let batch = prepare(deliveries).map_err(|cause| {
            Box::new(PublishError {
                published: Publication::requested(deliveries.len()),
                cause,
            })
        })?;
        match self.attempt(&batch).await {
            Err(error) if deadlocked(&error) => self.attempt(&batch).await,
            result => result,
        }
    }

    async fn attempt(&self, batch: &Batch<'_>) -> Result<Publication, Box<PublishError>> {
        let failed = |cause| {
            Box::new(PublishError {
                published: Publication::requested(batch.deliveries.len()),
                cause,
            })
        };
        let mut lease = self.lease().await.map_err(failed)?;
        let tx = lease
            .transaction()
            .await
            .map_err(|error| failed(error.into()))?;
        let mut counts = batch.counts;
        let receipts = write(&tx, batch, &mut counts).await.map_err(failed)?;
        if let Err(error) = tx.commit().await {
            return Err(self.reconcile(batch, error.into()).await);
        }
        counts.settle(&receipts);
        Ok(Publication { receipts, counts })
    }

    async fn reconcile(&self, batch: &Batch<'_>, cause: Error) -> Box<PublishError> {
        let mut published = Publication::requested(batch.deliveries.len());
        let receipts = match self.lease().await {
            Ok(lease) => load_receipts(&lease, &batch.deliveries, HashSet::new()).await,
            Err(error) => Err(error),
        };
        let cause = match receipts {
            Ok(receipts) => {
                published.counts.settle(&receipts);
                published.receipts = receipts;
                cause
            }
            Err(error) => Error::Inconsistent(format!(
                "commit failed ({cause}) and receipts could not be reloaded ({error})"
            )),
        };
        Box::new(PublishError { published, cause })
    }
}
