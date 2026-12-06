use std::collections::{BTreeSet, HashMap};
use std::time::SystemTime;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres::{Querier, Statement};

use super::{Outbox, Store, StoreError, column, parsed};
use crate::youtube::{DeliveryStatus, OutboxStatus};
use hololive_shared::youtube::contentid::logical_id;

const OUTBOXES: Statement = Statement::asset(include_str!(
    "../queries/load_terminal_community_shorts_outbox_results.sql"
));
const DELIVERIES: Statement = Statement::asset(include_str!(
    "../queries/load_terminal_community_shorts_outbox_results_2.sql"
));
const TRACKING: Statement = Statement::asset(include_str!(
    "../queries/load_terminal_community_shorts_tracking.sql"
));

const KINDS: [OutboxKind; 2] = [OutboxKind::NewShort, OutboxKind::CommunityPost];
const STATUSES: [OutboxStatus; 2] = [OutboxStatus::Sent, OutboxStatus::Failed];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tracking {
    pub actual_published_at: Option<SystemTime>,
    pub alarm_sent_at: Option<SystemTime>,
    pub alarm_latency_millis: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalResult {
    pub outbox_id: i64,
    pub kind: OutboxKind,
    pub channel_id: String,
    pub content_id: String,
    pub payload: String,
    pub status: OutboxStatus,
    pub sent_at: Option<SystemTime>,
    pub error: String,
    pub target_room_count: usize,
    pub successful_room_count: usize,
    pub failed_room_count: usize,
    pub aggregated_fail_reason: String,
    pub tracking: Option<Tracking>,
}

struct Child {
    status: DeliveryStatus,
    error: String,
}

fn summarize(outbox: Outbox, children: &[Child]) -> TerminalResult {
    let reasons: BTreeSet<&str> = children
        .iter()
        .map(|child| child.error.trim())
        .filter(|reason| !reason.is_empty())
        .collect();
    let error = outbox.error.trim().to_owned();
    let aggregated = if reasons.is_empty() {
        error.clone()
    } else {
        reasons.into_iter().collect::<Vec<_>>().join(" | ")
    };
    let count = |wanted: &[DeliveryStatus]| {
        children
            .iter()
            .filter(|child| wanted.contains(&child.status))
            .count()
    };
    TerminalResult {
        outbox_id: outbox.id,
        kind: outbox.kind,
        channel_id: outbox.channel_id,
        content_id: outbox.content_id.trim().to_owned(),
        payload: outbox.payload,
        status: outbox.status,
        sent_at: outbox.sent_at,
        error,
        target_room_count: children.len(),
        successful_room_count: count(&[DeliveryStatus::Sent]),
        failed_room_count: count(&[DeliveryStatus::Failed, DeliveryStatus::Quarantined]),
        aggregated_fail_reason: aggregated,
        tracking: None,
    }
}

fn tracking_key(result: &TerminalResult) -> Option<(OutboxKind, String)> {
    logical_id(result.kind, &result.content_id)
        .ok()
        .map(|id| (result.kind, id))
}

impl Store {
    pub async fn load_terminal_results(
        &self,
        outbox_ids: &[i64],
    ) -> Result<Vec<TerminalResult>, StoreError> {
        let ids = super::sorted_unique(outbox_ids.iter().copied());
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let lease = self.lease().await?;
        let kinds = KINDS.map(OutboxKind::label);
        let statuses = STATUSES.map(OutboxStatus::label);
        let outboxes: Vec<Outbox> = lease
            .query(&OUTBOXES, &[&ids, &kinds.as_slice(), &statuses.as_slice()])
            .await?
            .iter()
            .map(Outbox::decode)
            .collect::<Result<_, _>>()?;
        if outboxes.is_empty() {
            return Ok(Vec::new());
        }
        let found: Vec<i64> = outboxes.iter().map(|outbox| outbox.id).collect();
        let mut children: HashMap<i64, Vec<Child>> = HashMap::new();
        for row in &lease.query(&DELIVERIES, &[&found]).await? {
            let error: Option<String> = column(row, 9)?;
            children.entry(column(row, 1)?).or_default().push(Child {
                status: parsed(row, 3, "delivery status", |s| {
                    s.parse::<DeliveryStatus>().ok()
                })?,
                error: error.unwrap_or_default(),
            });
        }
        Ok(outboxes
            .into_iter()
            .map(|outbox| {
                let rows = children.remove(&outbox.id).unwrap_or_default();
                summarize(outbox, &rows)
            })
            .collect())
    }

    pub async fn attach_terminal_tracking(
        &self,
        results: &mut [TerminalResult],
    ) -> Result<(), StoreError> {
        let keys: Vec<(OutboxKind, String)> = results.iter().filter_map(tracking_key).collect();
        if keys.is_empty() {
            return Ok(());
        }
        let kinds: Vec<&str> = keys.iter().map(|(kind, _)| kind.label()).collect();
        let ids: Vec<&str> = keys.iter().map(|(_, id)| id.as_str()).collect();
        let mut tracked: HashMap<(OutboxKind, String), Tracking> = HashMap::new();
        for row in &self
            .lease()
            .await?
            .query(&TRACKING, &[&kinds, &ids])
            .await?
        {
            let kind = parsed(row, 0, "outbox kind", OutboxKind::parse)?;
            let tracking = Tracking {
                actual_published_at: column(row, 2)?,
                alarm_sent_at: column(row, 3)?,
                alarm_latency_millis: column(row, 4)?,
            };
            tracked.insert((kind, column(row, 1)?), tracking);
        }
        for result in results.iter_mut() {
            if let Some(key) = tracking_key(result) {
                result.tracking = tracked.get(&key).cloned();
            }
        }
        Ok(())
    }
}
