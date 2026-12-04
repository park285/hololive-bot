use std::fmt;

use super::Error;
use crate::postgres::{Fragment, Querier, Template};

const MAX_NAME_PARTS: usize = 3;
const MAX_IDENTIFIER_BYTES: usize = 63;
const ENSURE: Template = Template::asset(include_str!("queries/ensure_ledger.sql.tpl"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerTable(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerTableError {
    Empty,
    TooManyParts(String),
    InvalidPart { table: String, part: String },
}

impl fmt::Display for LedgerTableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("ledger table name is required"),
            Self::TooManyParts(table) => {
                write!(
                    f,
                    "invalid ledger table {table:?}: at most database.schema.table"
                )
            }
            Self::InvalidPart { table, part } => {
                write!(f, "invalid ledger table {table:?}: identifier {part:?}")
            }
        }
    }
}

impl std::error::Error for LedgerTableError {}

impl LedgerTable {
    pub fn parse(table: &str) -> Result<Self, LedgerTableError> {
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
