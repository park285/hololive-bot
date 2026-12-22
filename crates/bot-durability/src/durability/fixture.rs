use std::time::Duration;

use sqlitedb::WriteError;
use sqlitedb::rusqlite::{self, Connection, params};

use super::error::{ReadError, TxError};
use super::{ReplyHandoffClaim, Store, sql};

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

pub async fn seed_command(
    store: &Store,
    message_id: &str,
    claim_token: &str,
) -> Result<usize, WriteError<TxError>> {
    let (id, token) = (message_id.to_owned(), claim_token.to_owned());
    write(store, move |tx, now| {
        tx.execute(
            sql::COMMAND_EXECUTION_CLAIM,
            params![id, "webhook", token, now],
        )
    })
    .await
}

pub fn handoff_claim(
    attempts: u32,
    elapsed: Duration,
    replay_window_closed: bool,
) -> ReplyHandoffClaim {
    ReplyHandoffClaim::for_test(attempts, elapsed, replay_window_closed)
}
