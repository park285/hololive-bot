use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres::{Querier, Row, Statement};

use super::{StoreError, column, parsed};
use crate::youtube::LedgerStatus;
use crate::youtube::resolver::LedgerEvidence;
use hololive_shared::youtube::contentid::LogicalKey;

const LEDGER_ROWS: Statement =
    Statement::asset(include_str!("../queries/transition_ledger_rows.sql"));
const RECORD_SENT: Statement =
    Statement::asset(include_str!("../queries/delivery_ledger_record_sent.sql"));
const RECORD_QUARANTINED: Statement = Statement::asset(include_str!(
    "../queries/delivery_ledger_record_quarantined.sql"
));

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerRecord {
    pub key: LogicalKey,
    pub status: LedgerStatus,
    pub first_recorded_at: SystemTime,
    pub updated_at: SystemTime,
    pub sent_at: Option<SystemTime>,
    pub quarantined_at: Option<SystemTime>,
    pub source_delivery_id: Option<i64>,
}

impl LedgerRecord {
    fn decode(row: &Row) -> Result<Self, StoreError> {
        Ok(Self {
            key: LogicalKey {
                kind: parsed(row, 0, "ledger kind", OutboxKind::parse)?,
                logical_id: column(row, 1)?,
                room_id: column(row, 2)?,
            },
            status: parsed(row, 3, "ledger status", |s| s.parse::<LedgerStatus>().ok())?,
            first_recorded_at: column(row, 4)?,
            updated_at: column(row, 5)?,
            sent_at: column(row, 6)?,
            quarantined_at: column(row, 7)?,
            source_delivery_id: column(row, 8)?,
        })
    }

    pub fn evidence(&self) -> LedgerEvidence {
        LedgerEvidence {
            key: self.key.clone(),
            status: self.status,
            recorded_at: self.first_recorded_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerWrite {
    pub key: LogicalKey,
    pub observed_at: SystemTime,
    pub source_delivery_id: i64,
}

struct KeyColumns<'a> {
    kinds: Vec<&'static str>,
    logical_ids: Vec<&'a str>,
    room_ids: Vec<&'a str>,
}

fn key_columns<'a>(keys: impl Iterator<Item = &'a LogicalKey>) -> KeyColumns<'a> {
    let mut columns = KeyColumns {
        kinds: Vec::new(),
        logical_ids: Vec::new(),
        room_ids: Vec::new(),
    };
    for key in keys {
        columns.kinds.push(key.kind.label());
        columns.logical_ids.push(&key.logical_id);
        columns.room_ids.push(&key.room_id);
    }
    columns
}

pub(super) async fn load_ledger(
    querier: &impl Querier,
    keys: &[LogicalKey],
) -> Result<HashMap<LogicalKey, LedgerRecord>, StoreError> {
    if keys.is_empty() {
        return Ok(HashMap::new());
    }
    let columns = key_columns(keys.iter());
    let rows = querier
        .query(
            &LEDGER_ROWS,
            &[&columns.kinds, &columns.logical_ids, &columns.room_ids],
        )
        .await?;
    rows.iter()
        .map(|row| LedgerRecord::decode(row).map(|record| (record.key.clone(), record)))
        .collect()
}

pub(super) async fn record_ledger(
    querier: &impl Querier,
    status: LedgerStatus,
    writes: &[LedgerWrite],
) -> Result<(), StoreError> {
    if writes.is_empty() {
        return Ok(());
    }
    let mut seen = HashSet::new();
    if let Some(index) = writes.iter().position(|write| !seen.insert(&write.key)) {
        return Err(StoreError::Invalid(format!(
            "record delivery ledger writes: duplicate logical key at index {index}"
        )));
    }
    let columns = key_columns(writes.iter().map(|write| &write.key));
    let observed: Vec<SystemTime> = writes.iter().map(|write| write.observed_at).collect();
    let sources: Vec<i64> = writes
        .iter()
        .map(|write| write.source_delivery_id)
        .collect();
    let statement = match status {
        LedgerStatus::Sent => &RECORD_SENT,
        LedgerStatus::Quarantined => &RECORD_QUARANTINED,
    };
    querier
        .execute(
            statement,
            &[
                &columns.kinds,
                &columns.logical_ids,
                &columns.room_ids,
                &observed,
                &sources,
            ],
        )
        .await?;
    Ok(())
}

impl super::Store {
    pub async fn record_ledger(
        &self,
        status: LedgerStatus,
        writes: &[LedgerWrite],
    ) -> Result<(), StoreError> {
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        record_ledger(&tx, status, writes).await?;
        tx.commit().await.map_err(StoreError::Commit)
    }

    pub async fn ledger(
        &self,
        keys: &[LogicalKey],
    ) -> Result<HashMap<LogicalKey, LedgerRecord>, StoreError> {
        load_ledger(&self.lease().await?, keys).await
    }
}
