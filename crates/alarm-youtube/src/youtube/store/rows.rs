use std::str::FromStr;
use std::time::SystemTime;

use hololive_db::postgres::{self, FromSql, Row};
use hololive_model::contracts::youtube::OutboxKind;

use super::super::OutboxStatus;
use super::super::delivery::Delivery;
use super::error::StoreError;

pub(super) fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, StoreError> {
    row.try_get(index)
        .map_err(|error| StoreError::Db(postgres::Error::Db(error)))
}

pub(super) fn parsed<T: FromStr>(
    row: &Row,
    index: usize,
    name: &'static str,
) -> Result<T, StoreError> {
    let text: String = column(row, index)?;
    text.parse::<T>().map_err(|_| StoreError::Decode {
        column: name,
        value: text,
    })
}

impl Delivery {
    pub(super) fn decode(row: &Row) -> Result<Self, StoreError> {
        Ok(Self {
            id: column(row, 0)?,
            outbox_id: column(row, 1)?,
            room_id: column(row, 2)?,
            status: parsed(row, 3, "delivery status")?,
            attempt_count: column(row, 4)?,
            next_attempt_at: column(row, 5)?,
            created_at: column(row, 6)?,
            locked_at: column(row, 7)?,
            locked_by: column(row, 8)?,
            sent_at: column(row, 9)?,
            error: column(row, 10)?,
            row_version: column(row, 11)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outbox {
    pub id: i64,
    pub kind: OutboxKind,
    pub channel_id: String,
    pub content_id: String,
    pub payload: String,
    pub status: OutboxStatus,
    pub attempt_count: i32,
    pub next_attempt_at: SystemTime,
    pub created_at: SystemTime,
    pub locked_at: Option<SystemTime>,
    pub sent_at: Option<SystemTime>,
    pub error: String,
}

impl Outbox {
    pub(super) fn decode(row: &Row) -> Result<Self, StoreError> {
        Ok(Self {
            id: column(row, 0)?,
            kind: parsed(row, 1, "outbox kind")?,
            channel_id: column(row, 2)?,
            content_id: column(row, 3)?,
            payload: column(row, 4)?,
            status: parsed(row, 5, "outbox status")?,
            attempt_count: column(row, 6)?,
            next_attempt_at: column(row, 7)?,
            created_at: column(row, 8)?,
            locked_at: column(row, 9)?,
            sent_at: column(row, 10)?,
            error: column(row, 11)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Member {
    pub(super) delivery: Delivery,
    pub(super) kind: OutboxKind,
    pub(super) content_id: String,
    pub(super) payload: String,
    pub(super) outbox_created_at: SystemTime,
    pub(super) outbox_sent_at: Option<SystemTime>,
}

impl Member {
    pub(super) fn decode(row: &Row) -> Result<Self, StoreError> {
        Ok(Self {
            delivery: Delivery::decode(row)?,
            kind: parsed(row, 12, "outbox kind")?,
            content_id: column(row, 14)?,
            payload: column(row, 15)?,
            outbox_created_at: column(row, 16)?,
            outbox_sent_at: column(row, 17)?,
        })
    }
}
