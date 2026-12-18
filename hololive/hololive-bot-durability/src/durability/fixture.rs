use std::time::Duration;

use sqlitedb::WriteError;
use sqlitedb::rusqlite::{self, Connection};

use super::error::{ReadError, TxError};
use super::{ReplyHandoffClaim, Store};

pub async fn write<T, F>(store: &Store, apply: F) -> Result<T, WriteError<TxError>>
where
    F: FnOnce(&Connection, i64) -> rusqlite::Result<T> + Send + 'static,
    T: Send + 'static,
{
    store
        .write(move |tx, now| apply(tx, now).map_err(TxError::from))
        .await
}

pub async fn read<T, F>(store: &Store, query: F) -> Result<T, ReadError>
where
    F: FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    T: Send + 'static,
{
    store.read(move |connection, _| query(connection)).await
}

pub fn handoff_claim(
    attempts: u32,
    elapsed: Duration,
    replay_window_closed: bool,
) -> ReplyHandoffClaim {
    ReplyHandoffClaim::for_test(attempts, elapsed, replay_window_closed)
}
