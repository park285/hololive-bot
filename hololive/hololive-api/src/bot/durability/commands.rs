use std::num::NonZeroU32;
use std::time::Duration;

use sqlitedb::WriteError;
use sqlitedb::rusqlite::types::{Type, Value};
use sqlitedb::rusqlite::{self, OptionalExtension, params, params_from_iter};
use time::OffsetDateTime;

use super::error::{Error, Operation, TxError};
use super::{Store, count, identity, sql, timestamp};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandExecutionStatus {
    Claimed,
    Succeeded,
    Failed,
    OutcomeUnknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown command execution status")]
pub struct ParseCommandExecutionStatusError;

impl CommandExecutionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claimed => "claimed",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::OutcomeUnknown => "outcome_unknown",
        }
    }
}

impl std::str::FromStr for CommandExecutionStatus {
    type Err = ParseCommandExecutionStatusError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        [
            Self::Claimed,
            Self::Succeeded,
            Self::Failed,
            Self::OutcomeUnknown,
        ]
        .into_iter()
        .find(|status| status.as_str() == value)
        .ok_or(ParseCommandExecutionStatusError)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandOutcome {
    Succeeded,
    Failed,
    OutcomeUnknown,
}

impl CommandOutcome {
    pub const fn status(self) -> CommandExecutionStatus {
        match self {
            Self::Succeeded => CommandExecutionStatus::Succeeded,
            Self::Failed => CommandExecutionStatus::Failed,
            Self::OutcomeUnknown => CommandExecutionStatus::OutcomeUnknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandExecutionState {
    pub status: CommandExecutionStatus,
    pub claimed_at: OffsetDateTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::bot) enum WebhookClaim {
    Acquired,
    Existing(CommandExecutionState),
    NotOwned,
}

#[derive(Debug, thiserror::Error)]
#[error("unknown command execution status {0:?}")]
struct UnknownStatus(String);

#[derive(Clone, Debug)]
pub struct CommandExecutionRepository {
    store: Store,
}

impl CommandExecutionRepository {
    pub const fn new(store: Store) -> Self {
        Self { store }
    }

    pub async fn claim(
        &self,
        message_id: &str,
        command_kind: &str,
        claim_token: &str,
    ) -> Result<bool, Error> {
        let id = identity::message_id(message_id)?;
        let token = identity::claim_token(claim_token)?.to_owned();
        let kind = identity::command_kind(command_kind)?.to_owned();
        self.exec_one(
            sql::COMMAND_EXECUTION_CLAIM,
            vec![id.clone().into(), kind.into(), token.into()],
        )
        .await
        .map_err(|source| Error::write(Operation::ClaimCommand, Some(&id), source))
    }

    pub(in crate::bot) async fn claim_webhook(
        &self,
        message_id: &str,
        claim_token: &str,
    ) -> Result<WebhookClaim, Error> {
        let id = identity::message_id(message_id)?;
        let token = identity::claim_token(claim_token)?.to_owned();
        let key = id.clone();
        self.store
            .write(move |tx, now| {
                let owned: bool =
                    tx.query_row(sql::INBOX_OWNED, params![key, token, now], |row| row.get(0))?;
                if !owned {
                    return Ok(WebhookClaim::NotOwned);
                }
                if tx.execute(
                    sql::COMMAND_EXECUTION_CLAIM,
                    params![key, "webhook", token, now],
                )? == 1
                {
                    return Ok(WebhookClaim::Acquired);
                }
                tx.query_row(sql::COMMAND_EXECUTION_STATE, [key], state_row)
                    .map(WebhookClaim::Existing)
                    .map_err(TxError::from)
            })
            .await
            .map_err(|source| Error::write(Operation::ClaimCommand, Some(&id), source))
    }

    pub async fn complete(
        &self,
        message_id: &str,
        claim_token: &str,
        outcome: CommandOutcome,
    ) -> Result<bool, Error> {
        let id = identity::message_id(message_id)?;
        let token = identity::claim_token(claim_token)?.to_owned();
        let status = outcome.status().as_str().to_owned();
        self.exec_one(
            sql::COMMAND_EXECUTION_COMPLETE,
            vec![id.clone().into(), token.into(), status.into()],
        )
        .await
        .map_err(|source| Error::write(Operation::CompleteCommand, Some(&id), source))
    }

    pub async fn heartbeat(&self, message_id: &str, claim_token: &str) -> Result<bool, Error> {
        let id = identity::message_id(message_id)?;
        let token = identity::claim_token(claim_token)?.to_owned();
        self.exec_one(
            sql::COMMAND_EXECUTION_HEARTBEAT,
            vec![id.clone().into(), token.into()],
        )
        .await
        .map_err(|source| Error::write(Operation::HeartbeatCommand, Some(&id), source))
    }

    pub async fn state(&self, message_id: &str) -> Result<Option<CommandExecutionState>, Error> {
        let id = identity::message_id(message_id)?;
        let key = id.clone();
        self.store
            .read(move |connection, _| {
                connection
                    .query_row(sql::COMMAND_EXECUTION_STATE, [key], state_row)
                    .optional()
            })
            .await
            .map_err(|source| Error::read(Operation::InspectCommand, Some(&id), source))
    }

    pub async fn expire_stale_claims(
        &self,
        older_than: Duration,
        batch: NonZeroU32,
    ) -> Result<u64, Error> {
        let age_ms = identity::millis("stale claim age", older_than)?;
        self.store
            .write(move |tx, now| {
                tx.execute(
                    sql::COMMAND_EXECUTION_EXPIRE_STALE,
                    params![now, age_ms, batch.get()],
                )
                .map(count)
                .map_err(TxError::from)
            })
            .await
            .map_err(|source| Error::write(Operation::ExpireCommands, None, source))
    }

    async fn exec_one(
        &self,
        statement: &'static str,
        mut args: Vec<Value>,
    ) -> Result<bool, WriteError<TxError>> {
        self.store
            .write(move |tx, now| {
                args.push(now.into());
                tx.execute(statement, params_from_iter(args))
                    .map(|affected| affected == 1)
                    .map_err(TxError::from)
            })
            .await
    }
}

fn state_row(row: &rusqlite::Row<'_>) -> Result<CommandExecutionState, rusqlite::Error> {
    let status: String = row.get(0)?;
    let status = status.parse().map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(UnknownStatus(status)))
    })?;
    Ok(CommandExecutionState {
        status,
        claimed_at: timestamp(1, row.get(1)?)?,
    })
}
