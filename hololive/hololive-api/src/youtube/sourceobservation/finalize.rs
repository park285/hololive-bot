use std::time::Instant;

use hololive_shared::postgres::{Querier, Statement, Tx};

use super::application::Application;
use super::error::{Error, Invalid};
use super::failure::{REPLAY_EPOCH_EXPIRED, persist_dead_letter};
use super::observation::{Locked, Observation, Vocabulary, lock_claim};
use super::types::{
    Claim, DeadLetterInput, Finalized, Reconciled, bounded_error_detail, validate_text,
};
use super::{Repository, begin, finish};
use crate::youtube::reconcile::MAX_APPLICATIONS;

const WRITE_APPLICATIONS: Statement =
    Statement::asset(include_str!("queries/write_finalize_applications.sql"));
const COMPLETE: Statement =
    Statement::asset(include_str!("queries/complete_finalize_observation.sql"));
const UPDATE_OFFSET: Statement =
    Statement::asset(include_str!("queries/complete_finalize_observation_2.sql"));
const LOCK_RUNTIME: Statement =
    Statement::asset(include_str!("queries/repository_live_runtime_lock.sql"));
const REFRESH_RUNTIME: Statement =
    Statement::asset(include_str!("queries/repository_live_runtime_refresh.sql"));

const ACTION: &str = "finalize source observation";
const APPLICATION_ACTION: &str = "finalize source observation: application";

pub trait Reconcile: Sync {
    fn reconcile(
        &self,
        tx: &Tx<'_>,
        observation: &Observation,
    ) -> impl Future<Output = Result<Reconciled, Error>> + Send;
}

impl Repository {
    pub async fn finalize(
        &self,
        claim: &Claim,
        reconcile: &impl Reconcile,
        deadline: Instant,
    ) -> Result<Finalized, Error> {
        claim
            .validate()
            .map_err(Error::invalid("validate source observation claim"))?;
        let mut lease = self.control_lease(deadline, ACTION).await?;
        let tx = begin(&mut lease, ACTION).await?;
        let finalized = self.finalize_tx(&tx, claim, reconcile).await;
        finish(tx, ACTION, finalized).await
    }

    async fn finalize_tx(
        &self,
        tx: &Tx<'_>,
        claim: &Claim,
        reconcile: &impl Reconcile,
    ) -> Result<Finalized, Error> {
        lock_live_runtime(tx).await?;
        let locked = lock_claim(tx, claim).await?;
        let observation = match self.admit(tx, locked).await? {
            Admission::Rejected(finalized) => return Ok(finalized),
            Admission::Admitted(observation) => observation,
        };
        let reconciled = reconcile.reconcile(tx, &observation).await?;
        write_applications(tx, observation.id, &reconciled.applications).await?;
        complete(tx, claim, &observation).await?;
        refresh_live_runtime(tx, &reconciled.live_runtime_video_ids).await?;
        Ok(Finalized {
            reconciled,
            unsupported: false,
            effective_at: observation.effective_at,
            source_event_fallback: observation.source_event_fallback,
        })
    }

    async fn admit(&self, tx: &Tx<'_>, locked: Locked) -> Result<Admission, Error> {
        let (code, detail, unsupported) = match locked.vocabulary {
            _ if locked.replay_epoch_rejected => (REPLAY_EPOCH_EXPIRED, String::new(), false),
            Vocabulary::UnknownContract(detail) => ("unsupported_contract", detail, true),
            Vocabulary::UnknownShape(version, detail) => {
                if self.supported.supports(&version) {
                    ("invalid_payload", detail, false)
                } else {
                    ("unsupported_contract", contract_detail(&version), true)
                }
            }
            Vocabulary::Known(observation) => match self.rejection(&observation) {
                Some(Rejection(code, detail, unsupported)) => (code, detail, unsupported),
                None => return Ok(Admission::Admitted(observation)),
            },
        };
        let input = DeadLetterInput {
            observation_id: locked.id,
            lease_token: locked.lease_token,
            error_code: code.to_owned(),
            error_detail: bounded_error_detail(&detail).to_owned(),
        };
        persist_dead_letter(tx, &input).await?;
        Ok(Admission::Rejected(Finalized {
            reconciled: Reconciled::default(),
            unsupported,
            effective_at: locked.effective_at,
            source_event_fallback: locked.source_event_fallback,
        }))
    }

    fn rejection(&self, observation: &Observation) -> Option<Rejection> {
        let version = observation.contract_version();
        if !self.supported.supports(&version) {
            return Some(Rejection(
                "unsupported_contract",
                contract_detail(&version),
                true,
            ));
        }
        observation
            .envelope
            .validate_and_canonical_payload()
            .err()
            .map(|error| Rejection("invalid_payload", error.to_string(), false))
    }
}

fn contract_detail(version: &super::types::ContractVersion) -> String {
    format!(
        "provider={} kind={} schema={} generation={}",
        version.provider.as_str(),
        version.kind.as_str(),
        version.schema,
        version.generation
    )
}

struct Rejection(&'static str, String, bool);

enum Admission {
    Rejected(Finalized),
    Admitted(Box<Observation>),
}

pub(super) async fn write_applications(
    querier: &impl Querier,
    observation_id: i64,
    applications: &[Application],
) -> Result<(), Error> {
    if applications.len() > MAX_APPLICATIONS {
        return Err(Error::invalid(ACTION)(Invalid::ApplicationCount));
    }
    let mut kinds = Vec::with_capacity(applications.len());
    let mut keys = Vec::with_capacity(applications.len());
    let mut decisions = Vec::with_capacity(applications.len());
    for application in applications {
        validate_text("application entity key", &application.key, 256)
            .map_err(Error::invalid(APPLICATION_ACTION))?;
        kinds.push(application.kind.label());
        keys.push(application.key.as_str());
        decisions.push(application.decision.label());
    }
    querier
        .execute(
            &WRITE_APPLICATIONS,
            &[&observation_id, &kinds, &keys, &decisions],
        )
        .await
        .map_err(Error::query(
            "finalize source observation: insert application audit batch",
        ))?;
    Ok(())
}

async fn complete(tx: &Tx<'_>, claim: &Claim, observation: &Observation) -> Result<(), Error> {
    tx.query_opt(&COMPLETE, &[&observation.id, &observation.lease_token])
        .await
        .map_err(Error::query(
            "finalize source observation: complete queue item",
        ))?
        .ok_or(Error::ClaimLost)?;
    tx.execute(
        &UPDATE_OFFSET,
        &[
            &claim.consumer_name,
            &observation.kind().as_str(),
            &observation.id,
            &observation.effective_at,
        ],
    )
    .await
    .map_err(Error::query(
        "finalize source observation: update consumer offset",
    ))?;
    Ok(())
}

pub(super) async fn lock_live_runtime(querier: &impl Querier) -> Result<(), Error> {
    querier
        .execute(&LOCK_RUNTIME, &[])
        .await
        .map_err(Error::query("lock youtube live runtime state"))?;
    Ok(())
}

pub(super) async fn refresh_live_runtime(
    querier: &impl Querier,
    video_ids: &[String],
) -> Result<(), Error> {
    if video_ids.is_empty() {
        return Ok(());
    }
    querier
        .execute(&REFRESH_RUNTIME, &[&video_ids])
        .await
        .map_err(Error::query("refresh youtube live runtime state"))?;
    Ok(())
}
