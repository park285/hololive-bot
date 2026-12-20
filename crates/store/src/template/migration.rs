use std::io::{self, Write};

use hololive_db::postgres::{self, IsolationLevel, Pool, Querier, Statement, TxOptions};
use serde::Serialize;
use templates::{Bundle, Entry, Key, Scope};
use thiserror::Error;

use super::engine::CONTRACT;
use crate::messagestrings;

const NOTIFICATIONS: Statement = Statement::asset(include_str!("queries/load.sql"));
const SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("unsupported template scope for {0}")]
    Scope(String),
    #[error("invalid format arguments in {0}")]
    Format(String),
    #[error("encoded template snapshot exceeds 64 MiB")]
    Snapshot(#[source] serde_json::Error),
    #[error("read PostgreSQL message templates")]
    Query(#[from] postgres::Error),
    #[error("import message strings")]
    Strings(#[from] messagestrings::Error),
}

pub async fn import(pool: &Pool) -> Result<Bundle, ImportError> {
    let mut lease = pool.acquire().await?;
    let tx = lease
        .transaction_with(TxOptions {
            isolation: Some(IsolationLevel::RepeatableRead),
            read_only: true,
            deferrable: false,
        })
        .await?;
    let notifications = tx.query(&NOTIFICATIONS, &[]).await?;
    let literals = messagestrings::entries(&tx).await?;
    tx.commit().await?;
    let mut entries = Vec::with_capacity(notifications.len() + literals.len());
    for row in notifications {
        let name = row.try_get::<_, &str>(0).map_err(postgres::Error::Db)?;
        let variant = row.try_get::<_, &str>(1).map_err(postgres::Error::Db)?;
        let channel = row
            .try_get::<_, Option<String>>(2)
            .map_err(postgres::Error::Db)?;
        entries.push(Entry {
            key: Key::new(name, "ko", variant),
            scope: channel.map_or(Scope::Base, Scope::Channel),
            body: row.try_get(3).map_err(postgres::Error::Db)?,
        });
    }
    entries.extend(literals.into_iter().map(|(namespace, name, body)| Entry {
        key: Key::new(&format!("{namespace}/{name}"), "ko", "plain"),
        scope: Scope::Base,
        body,
    }));
    let bundle = Bundle {
        id: "postgres-initial".into(),
        contract_id: CONTRACT.into(),
        defaults_ref: "postgres/notification_templates+message_strings".into(),
        entries,
    };
    check_entries(&bundle)?;
    Ok(bundle)
}

pub fn channel_target(name: &str) -> bool {
    use super::TemplateKey;
    name.parse::<TemplateKey>().is_ok_and(|key| {
        !matches!(
            key,
            TemplateKey::CmdAlarmList
                | TemplateKey::CmdAlarmCleared
                | TemplateKey::CmdHelp
                | TemplateKey::CmdMemberDirectory
                | TemplateKey::CmdCalendar
                | TemplateKey::CmdMemberNotFound
                | TemplateKey::CmdAmbiguousMember
        )
    })
}

pub fn check_entries(bundle: &Bundle) -> Result<(), ImportError> {
    for entry in &bundle.entries {
        let name = &entry.key.name;
        let literal = name.contains('/');
        if matches!(entry.scope, Scope::Room(_))
            || matches!(&entry.scope, Scope::Channel(id)
                if literal || id.is_empty() || id.trim() != id)
        {
            return Err(ImportError::Scope(name.clone()));
        }
        if literal && !super::strings::valid_arguments(name, &entry.body) {
            return Err(ImportError::Format(name.clone()));
        }
    }
    check_snapshot_size(bundle, SNAPSHOT_BYTES).map_err(ImportError::Snapshot)
}

struct ByteBudget(usize);

impl Write for ByteBudget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("snapshot byte limit exceeded"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn check_snapshot_size(bundle: &Bundle, limit: usize) -> serde_json::Result<()> {
    #[derive(Serialize)]
    struct Document<'a> {
        version: u8,
        generation: i64,
        bundle: &'a Bundle,
    }

    let snapshot = Document {
        version: 1,
        generation: i64::MAX,
        bundle,
    };
    serde_json::to_writer(ByteBudget(limit), &snapshot)
}
