use hololive_db::postgres::Querier;

use super::super::error::Error;
use super::super::observation::Observation;
use super::conflict::{Conflict, persist_conflict};
use super::live::lock_subject;

pub(super) mod photo;
pub(super) mod profile;

async fn lock(querier: &impl Querier, name: &str, channel_id: &str) -> Result<(), Error> {
    lock_subject(querier, &format!("{name}:{channel_id}")).await
}

async fn conflict(
    querier: &impl Querier,
    observation: &Observation,
    entity_kind: &'static str,
    field: &str,
    existing: &str,
    attempted: &str,
) -> Result<(), Error> {
    let conflict = Conflict {
        entity_kind,
        entity_key: observation.subject_key(),
        field,
        existing_sha256: existing,
        attempted_sha256: attempted,
    };
    persist_conflict(querier, observation, &conflict).await
}
