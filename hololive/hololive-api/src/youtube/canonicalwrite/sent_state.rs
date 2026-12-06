use std::collections::HashMap;
use std::time::SystemTime;

use hololive_shared::postgres::{Querier, Statement};

use super::column;
use super::derive::community_or_short;
use super::error::WriteError;
use crate::youtube::model::Tracking;

const LOAD_OUTBOX: Statement =
    Statement::asset(include_str!("queries/load_persisted_outbox_sent_state.sql"));
const LOAD_DELIVERY: Statement = Statement::asset(include_str!(
    "queries/merge_persisted_delivery_sent_state.sql"
));
const SENT: &str = "SENT";

type Identity = (String, String);

fn tracked_identity(row: &Tracking) -> Option<Identity> {
    let content_id = row.content_id.trim();
    (community_or_short(row.kind) && !content_id.is_empty())
        .then(|| (row.kind.label().to_owned(), content_id.to_owned()))
}

fn keep_earliest(sent: &mut HashMap<Identity, SystemTime>, identity: &Identity, at: SystemTime) {
    sent.entry(identity.clone())
        .and_modify(|existing| *existing = (*existing).min(at))
        .or_insert(at);
}

#[derive(Default)]
struct Outbox {
    sent: HashMap<Identity, SystemTime>,
    by_id: HashMap<i64, Identity>,
    ids: Vec<i64>,
}

async fn load_outbox(querier: &impl Querier, inputs: &[Identity]) -> Result<Outbox, WriteError> {
    const ACTION: &str = "query outbox rows";
    let kinds: Vec<&str> = inputs.iter().map(|(kind, _)| kind.as_str()).collect();
    let ids: Vec<&str> = inputs.iter().map(|(_, id)| id.as_str()).collect();
    let rows = querier
        .query(&LOAD_OUTBOX, &[&kinds, &ids])
        .await
        .map_err(WriteError::query(ACTION))?;
    let mut outbox = Outbox::default();
    for row in &rows {
        let content_id: String = column(row, 2, ACTION)?;
        let content_id = content_id.trim();
        if content_id.is_empty() {
            continue;
        }
        let id: i64 = column(row, 0, ACTION)?;
        let identity = (column::<String>(row, 1, ACTION)?, content_id.to_owned());
        if let Some(at) = column::<Option<SystemTime>>(row, 3, ACTION)? {
            keep_earliest(&mut outbox.sent, &identity, at);
        }
        outbox.by_id.insert(id, identity);
        outbox.ids.push(id);
    }
    Ok(outbox)
}

async fn merge_deliveries(querier: &impl Querier, outbox: &mut Outbox) -> Result<(), WriteError> {
    const ACTION: &str = "query sent delivery rows";
    if outbox.ids.is_empty() {
        return Ok(());
    }
    let rows = querier
        .query(&LOAD_DELIVERY, &[&outbox.ids, &SENT])
        .await
        .map_err(WriteError::query(ACTION))?;
    for row in &rows {
        let id: i64 = column(row, 0, ACTION)?;
        let Some(at) = column::<Option<SystemTime>>(row, 1, ACTION)? else {
            continue;
        };
        if let Some(identity) = outbox.by_id.get(&id) {
            keep_earliest(&mut outbox.sent, identity, at);
        }
    }
    Ok(())
}

pub(super) async fn reconcile(
    querier: &impl Querier,
    tracking: &mut [Tracking],
) -> Result<(), WriteError> {
    let mut inputs: Vec<Identity> = Vec::new();
    for identity in tracking.iter().filter_map(tracked_identity) {
        if !inputs.contains(&identity) {
            inputs.push(identity);
        }
    }
    if inputs.is_empty() {
        return Ok(());
    }
    let mut outbox = load_outbox(querier, &inputs).await?;
    merge_deliveries(querier, &mut outbox).await?;
    for row in tracking.iter_mut() {
        let Some(at) =
            tracked_identity(row).and_then(|identity| outbox.sent.get(&identity).copied())
        else {
            continue;
        };
        if row.alarm_sent_at.is_none_or(|existing| at < existing) {
            row.alarm_sent_at = Some(at);
        }
    }
    Ok(())
}
