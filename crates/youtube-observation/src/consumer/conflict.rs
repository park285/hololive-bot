use hololive_db::postgres::{Querier, Statement};

use super::super::error::Error;
use super::super::observation::Observation;

pub(super) const PERSIST_CONFLICT: Statement =
    Statement::asset(include_str!("../queries/persist_reconcile_conflict.sql"));

pub(super) const KEEP_EXISTING: &str = "KEEP_EXISTING";

pub struct Conflict<'a> {
    pub(super) entity_kind: &'static str,
    pub(super) entity_key: &'a str,
    pub(super) field: &'a str,
    pub(super) existing_sha256: &'a str,
    pub(super) attempted_sha256: &'a str,
}

pub async fn persist_conflict(
    querier: &impl Querier,
    observation: &Observation,
    conflict: &Conflict<'_>,
) -> Result<(), Error> {
    let envelope = &observation.envelope;
    querier
        .execute(
            &PERSIST_CONFLICT,
            &[
                &observation.id,
                &envelope.provider.as_str(),
                &envelope.observation_kind.as_str(),
                &envelope.subject_key,
                &envelope.observation_key,
                &envelope.evidence_sha256,
                &conflict.entity_kind,
                &conflict.entity_key,
                &conflict.field,
                &observation.effective_at,
                &conflict.existing_sha256,
                &conflict.attempted_sha256,
                &KEEP_EXISTING,
            ],
        )
        .await
        .map_err(Error::query("insert reconcile conflict"))?;
    Ok(())
}
