use std::io::{self, Write};

use serde::Serialize;
use templates::{Bundle, Scope};
use thiserror::Error;

const DEFAULTS: &str = include_str!("defaults.json");
const SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum EntryError {
    #[error("unsupported template scope for {0}")]
    Scope(String),
    #[error("invalid format arguments in {0}")]
    Format(String),
    #[error("encoded template snapshot exceeds 64 MiB")]
    Snapshot(#[source] serde_json::Error),
}

pub fn defaults() -> serde_json::Result<Bundle> {
    serde_json::from_str(DEFAULTS)
}

pub fn channel_target(name: &str) -> bool {
    use super::key::TemplateKey;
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

pub fn check_entries(bundle: &Bundle) -> Result<(), EntryError> {
    for entry in &bundle.entries {
        let name = &entry.key.name;
        let literal = name.contains('/');
        if matches!(entry.scope, Scope::Room(_))
            || matches!(&entry.scope, Scope::Channel(id)
                if literal || id.is_empty() || id.trim() != id)
        {
            return Err(EntryError::Scope(name.clone()));
        }
        if literal && !super::strings::valid_arguments(name, &entry.body) {
            return Err(EntryError::Format(name.clone()));
        }
    }
    check_snapshot_size(bundle, SNAPSHOT_BYTES).map_err(EntryError::Snapshot)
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
