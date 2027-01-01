use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use hololive_db::postgres::{Querier, Row, Statement, Template};
use serde::Deserialize;
use serde_json::Value;

use super::{
    connection::{Store, Worker},
    error::Error,
    model::{Claim, MAX_PER_SEND_UNIT, Status, releasable},
    redact::StoredError,
    rows::{column, limit, millis, status},
    transition::Terminal,
};
use crate::payload::{DeliveryContext, Event};

const PAYLOAD_ERROR: &str = "payload";
const READY_PREDICATE: &str = "/* fragment:ready_predicate */";
const LOAD_EVENTS: Statement = Statement::asset(include_str!("queries/load_events_by_id.sql"));

static CLAIM_DUE: LazyLock<Statement> =
    LazyLock::new(|| ready(include_str!("queries/claim_due.sql")));
static READY_SNAPSHOT: LazyLock<Statement> =
    LazyLock::new(|| ready(include_str!("queries/delivery_ready_snapshot.sql")));

fn ready(sql: &'static str) -> Statement {
    Template::asset(sql).fill(
        READY_PREDICATE,
        &Template::asset(include_str!("queries/delivery_ready_predicate.sql")),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Leased {
    pub delivery: Claimed,
    pub event: Event,
    pub context: DeliveryContext,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claimed {
    pub claim: Claim,
    pub event_id: i64,
    pub room_id: String,
    pub claim_keys: Vec<String>,
    pub unit: super::request::Unit,
    pub unpinned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejected {
    pub claim: Claim,
    pub error: StoredError,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drained {
    pub leased: Vec<Leased>,
    pub rejected: Vec<Rejected>,
    pub release: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ready {
    pub depth: u64,
    pub oldest: Duration,
}

fn claimed(row: &Row) -> Result<(Claimed, Value), Error> {
    if status(row, 10)? != Status::Leased {
        return Err(Error::Inconsistent(
            "claimed delivery is not leased".to_owned(),
        ));
    }
    Ok((
        Claimed {
            claim: Claim {
                id: column(row, 0)?,
                attempt: column(row, 11)?,
            },
            event_id: column(row, 1)?,
            room_id: column(row, 2)?,
            claim_keys: column(row, 4)?,
            unit: super::request::Unit {
                id: column(row, 7)?,
                client_request_id: column(row, 8)?,
            },
            unpinned: column(row, 9)?,
        },
        column(row, 5)?,
    ))
}

fn decode(
    delivery: &Claimed,
    context: &Value,
    events: &HashMap<i64, Value>,
) -> Result<(Event, DeliveryContext), StoredError> {
    let payload = events
        .get(&delivery.event_id)
        .ok_or_else(|| StoredError::new(PAYLOAD_ERROR, "missing event payload"))?;
    let event = Event::deserialize(payload)
        .map_err(|error| StoredError::new(PAYLOAD_ERROR, &format!("invalid payload: {error}")))?;
    let context = DeliveryContext::deserialize(context).map_err(|error| {
        StoredError::new(PAYLOAD_ERROR, &format!("invalid delivery context: {error}"))
    })?;
    Ok((event, context))
}

fn distinct_events(claimed: &[(Claimed, Value)]) -> Vec<i64> {
    let mut seen = HashSet::new();
    claimed
        .iter()
        .map(|(delivery, _)| delivery.event_id)
        .filter(|id| *id > 0 && seen.insert(*id))
        .collect()
}

impl Worker {
    pub(super) async fn claim_due(
        &self,
        max: u32,
        lease: Duration,
    ) -> Result<Vec<(Claimed, Value)>, Error> {
        let max = limit(max)?;
        let lease = millis(lease)?;
        let rows = self
            .lease()
            .await?
            .query(&CLAIM_DUE, &[&max, &self.id(), &lease, &MAX_PER_SEND_UNIT])
            .await?;
        rows.iter().map(claimed).collect()
    }

    pub async fn drain(&self, max: u32, lease: Duration) -> Result<Drained, Error> {
        let claimed = self.claim_due(max, lease).await?;
        let events = match self.store().load_events(&distinct_events(&claimed)).await {
            Ok(events) => events,
            Err(error) => {
                let claims: Vec<Claim> =
                    claimed.iter().map(|(delivery, _)| delivery.claim).collect();
                return Err(self.release_after(&claims, error).await);
            }
        };
        let (drained, terminals) = partition_claimed(claimed, &events);
        if !terminals.is_empty()
            && let Err(cause) = self.move_to_dlq(&terminals).await
        {
            let claims: Vec<Claim> = drained
                .leased
                .iter()
                .map(|leased| leased.delivery.claim)
                .chain(terminals.iter().map(|terminal| terminal.claim))
                .collect();
            return Err(self.release_after(&claims, cause).await);
        }
        Ok(drained)
    }

    async fn release_after(&self, claims: &[Claim], cause: Error) -> Error {
        match self.release_leased(claims).await {
            Ok(()) => cause,
            Err(error) => {
                Error::Inconsistent(format!("{cause}; release failed outbox batch: {error}"))
            }
        }
    }
}

fn partition_claimed(
    claimed: Vec<(Claimed, Value)>,
    events: &HashMap<i64, Value>,
) -> (Drained, Vec<Terminal>) {
    type UnitItems = Vec<(Claimed, Value)>;
    let mut by_unit: HashMap<i64, UnitItems> = HashMap::new();
    let mut order = Vec::new();
    for item in claimed {
        let unit_id = item.0.unit.id;
        if !by_unit.contains_key(&unit_id) {
            order.push(unit_id);
        }
        by_unit.entry(unit_id).or_default().push(item);
    }
    let mut drained = Drained::default();
    let mut terminals = Vec::new();
    for unit_id in order {
        let items = by_unit.remove(&unit_id).unwrap_or_default();
        partition_unit(items, events, &mut drained, &mut terminals);
    }
    (drained, terminals)
}

fn partition_unit(
    items: Vec<(Claimed, Value)>,
    events: &HashMap<i64, Value>,
    drained: &mut Drained,
    terminals: &mut Vec<Terminal>,
) {
    let mut decoded = Vec::with_capacity(items.len());
    for (delivery, context) in &items {
        match decode(delivery, context, events) {
            Ok(pair) => decoded.push(pair),
            Err(error) => {
                reject_unit(items, &error, drained, terminals);
                return;
            }
        }
    }
    for ((delivery, _), (event, context)) in items.into_iter().zip(decoded) {
        drained.leased.push(Leased {
            delivery,
            event,
            context,
        });
    }
}

fn reject_unit(
    items: Vec<(Claimed, Value)>,
    error: &StoredError,
    drained: &mut Drained,
    terminals: &mut Vec<Terminal>,
) {
    for (delivery, _) in items {
        terminals.push(Terminal {
            claim: delivery.claim,
            error: error.clone(),
        });
        drained.release.extend(releasable(&delivery.claim_keys));
        drained.rejected.push(Rejected {
            claim: delivery.claim,
            error: error.clone(),
        });
    }
}

impl Store {
    async fn load_events(&self, ids: &[i64]) -> Result<HashMap<i64, Value>, Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = self.lease().await?.query(&LOAD_EVENTS, &[&ids]).await?;
        rows.iter()
            .map(|row| Ok((column(row, 0)?, column(row, 1)?)))
            .collect()
    }

    pub async fn ready(&self) -> Result<Ready, Error> {
        let row = self.lease().await?.query_one(&READY_SNAPSHOT, &[]).await?;
        let depth: i64 = column(&row, 0)?;
        let seconds: f64 = column(&row, 1)?;
        Ok(Ready {
            depth: u64::try_from(depth).unwrap_or_default(),
            oldest: Duration::try_from_secs_f64(seconds).unwrap_or_default(),
        })
    }
}
