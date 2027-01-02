use std::num::NonZeroU32;
use std::time::Duration;

use sqlitedb::rusqlite::params;

use super::error::{Error, Invalid, Operation, TxError};
use super::{connection::Store, convert::count, identity, sql};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DurableLedgerMaintenance {
    pub deleted_inbox: u64,
    pub deleted_command: u64,
    pub deleted_outbox: u64,
}

#[derive(Clone, Debug)]
pub struct DurableLedgerRepository {
    store: Store,
}

impl DurableLedgerRepository {
    pub const fn new(store: Store) -> Self {
        Self { store }
    }

    pub async fn maintain(
        &self,
        terminal_retention: Duration,
        manual_review_retention: Duration,
        batch: NonZeroU32,
    ) -> Result<DurableLedgerMaintenance, Error> {
        let terminal_ms = identity::millis("terminal retention", terminal_retention)?;
        let manual_review_ms =
            identity::millis("manual review retention", manual_review_retention)?;
        if manual_review_retention < terminal_retention {
            return Err(Invalid::RetentionOrder.into());
        }
        let batch = batch.get();
        self.store
            .write(move |tx, now| {
                let (terminal_cutoff, manual_review_cutoff) =
                    (now - terminal_ms, now - manual_review_ms);
                Ok::<_, TxError>(DurableLedgerMaintenance {
                    deleted_inbox: count(
                        tx.execute(sql::DURABLE_PRUNE_INBOX, params![terminal_cutoff, batch])?,
                    ),
                    deleted_command: count(
                        tx.execute(sql::DURABLE_PRUNE_COMMAND, params![terminal_cutoff, batch])?,
                    ),
                    deleted_outbox: count(tx.execute(
                        sql::DURABLE_PRUNE_OUTBOX,
                        params![terminal_cutoff, manual_review_cutoff, batch],
                    )?),
                })
            })
            .await
            .map_err(|source| Error::write(Operation::PruneLedgers, None, source))
    }
}
