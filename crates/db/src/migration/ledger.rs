use std::str::FromStr;

use super::error::Error;
use crate::postgres::{Fragment, Querier, Template};
use thiserror::Error;

const MAX_NAME_PARTS: usize = 3;
const MAX_IDENTIFIER_BYTES: usize = 63;
const ENSURE: Template = Template::asset(include_str!("queries/ensure_ledger.sql.tpl"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerTable(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LedgerTableError {
    #[error("ledger table name is required")]
    Empty,
    #[error("invalid ledger table {0:?}: at most database.schema.table")]
    TooManyParts(String),
    #[error("invalid ledger table {table:?}: identifier {part:?}")]
    InvalidPart { table: String, part: String },
}

impl FromStr for LedgerTable {
    type Err = LedgerTableError;

    fn from_str(table: &str) -> Result<Self, Self::Err> {
        let table = table.trim();
        if table.is_empty() {
            return Err(LedgerTableError::Empty);
        }
        if table.split('.').count() > MAX_NAME_PARTS {
            return Err(LedgerTableError::TooManyParts(table.to_owned()));
        }
        let parts = table
            .split('.')
            .map(|part| quote(table, part.trim()))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self(parts.join(".")))
    }
}

impl LedgerTable {
    pub async fn ensure(&self, querier: &impl Querier) -> Result<(), Error> {
        let statement = ENSURE.fill("{{ledger_table}}", self);
        querier
            .batch_execute(statement.sql())
            .await
            .map_err(Error::Ledger)
    }
}

impl Fragment for LedgerTable {
    fn text(&self) -> &str {
        &self.0
    }
}

fn quote(table: &str, part: &str) -> Result<String, LedgerTableError> {
    let valid = !part.is_empty()
        && part.len() <= MAX_IDENTIFIER_BYTES
        && part
            .chars()
            .enumerate()
            .all(|(index, c)| c == '_' || c.is_alphabetic() || (index > 0 && c.is_numeric()));
    if valid {
        Ok(format!("\"{part}\""))
    } else {
        Err(LedgerTableError::InvalidPart {
            table: table.to_owned(),
            part: part.to_owned(),
        })
    }
}
