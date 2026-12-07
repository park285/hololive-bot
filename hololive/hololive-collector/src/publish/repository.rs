use std::time::{Duration, Instant, SystemTime};

use hololive_shared::contracts::sourceobservation::{
    DurableTuple, FailureDiagnostic, LeaseProof, ObservationKind, Provider,
};
use hololive_shared::postgres::{self, Json, Lease, Pool, Querier, Row, Statement, Tx};
use serde_json::value::RawValue;
use tokio::time::timeout_at;

use super::{Error, Prepared};
use crate::collection::{DeferCollectionInput, JobContract, JobKind, JobMembership, Revoked};
use crate::joblease::{
    VerifiedFence, complete_lease, complete_lease_with_error, defer_lease, verify_membership,
};
use crate::pgrow::column;

const LOCK_PROJECTION: Statement = Statement::asset(include_str!(
    "../../internal/runtime/sourceobservation/queries/publish_verification_batch.sql"
));
const LOCK_FENCE: Statement = Statement::asset(include_str!(
    "../../internal/runtime/sourceobservation/queries/publish_verification_batch_2.sql"
));
const TARGETS_ENABLED: Statement = Statement::asset(include_str!(
    "../../internal/runtime/sourceobservation/queries/publish_verification_batch_3.sql"
));
const CONTRACTS_CURRENT: Statement = Statement::asset(include_str!(
    "../../internal/runtime/sourceobservation/queries/publish_verification_batch_4.sql"
));
const PUBLISH_SET: Statement = Statement::asset(include_str!(
    "../../internal/runtime/sourceobservation/queries/publish_observation_set.sql"
));
const LATEST_CURSOR: Statement = Statement::asset(include_str!(
    "../../internal/runtime/sourceobservation/queries/latest_checkpoint_cursor.sql"
));

const PUBLISH_OPERATION: &str = "publish source observation batch";
const COLLISION_DETAIL: &str = "observation identity collided with existing evidence";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Inserted,
    Duplicate,
    Collision,
}

impl Outcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inserted => "INSERTED",
            Self::Duplicate => "DUPLICATE",
            Self::Collision => "COLLISION",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Published {
    pub observation_id: i64,
    pub outcome: Outcome,
    pub accepted_interval: Option<Duration>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublishResult {
    pub results: Vec<Published>,
    pub encoded_bytes: usize,
}

impl PublishResult {
    pub fn has_collision(&self) -> bool {
        self.results
            .iter()
            .any(|published| published.outcome == Outcome::Collision)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Terminal<'a> {
    Complete,
    Defer(&'a DeferCollectionInput),
}

#[derive(Clone)]
pub struct Repository {
    pool: Pool,
    db_timeout: Duration,
}

impl Repository {
    pub const fn new(pool: Pool, db_timeout: Duration) -> Self {
        Self { pool, db_timeout }
    }

    pub async fn publish(
        &self,
        prepared: &Prepared,
        terminal: Terminal<'_>,
        budget: Duration,
    ) -> Result<PublishResult, Error> {
        let contract = JobKind::lookup(prepared.provider(), &prepared.lease().collection_job_kind)
            .ok_or(Error::Revoked(Revoked::FenceLost))?
            .contract();
        let mut lease = connect(&self.pool, budget).await?;
        let tx = lease.transaction().await.map_err(db(PUBLISH_OPERATION))?;
        let published = publish_tx(&tx, prepared, contract, terminal).await;
        let mut result = finish(tx, published).await?;
        result.encoded_bytes = prepared.encoded_bytes();
        Ok(result)
    }

    pub async fn latest_checkpoint_cursor(
        &self,
        provider: Provider,
        kind: ObservationKind,
        subject: &str,
    ) -> Result<Option<String>, Error> {
        let operation = "load latest checkpoint cursor";
        if subject.trim().is_empty() || subject.trim() != subject || subject.len() > 256 {
            return Err(Error::Invalid("subject key is outside bounds".to_owned()));
        }
        let lease = connect_ordinary(&self.pool, self.db_timeout).await?;
        let row = lease
            .query_opt(
                &LATEST_CURSOR,
                &[&provider.as_str(), &kind.as_str(), &subject],
            )
            .await
            .map_err(db(operation))?;
        let cursor: Option<Json<Box<RawValue>>> = match row {
            Some(row) => column(&row, 0).map_err(db(operation))?,
            None => None,
        };
        Ok(cursor.map(|Json(raw)| raw.get().to_owned()))
    }
}

pub(super) async fn connect_ordinary(pool: &Pool, budget: Duration) -> Result<Lease, Error> {
    let deadline = Instant::now() + budget;
    let mut lease = timeout_at(deadline.into(), pool.acquire())
        .await
        .map_err(|_| Error::Timeout("acquire database connection"))?
        .map_err(db("acquire database connection"))?;
    lease.set_deadline(deadline);
    Ok(lease)
}

async fn connect(pool: &Pool, budget: Duration) -> Result<Lease, Error> {
    let deadline = Instant::now() + budget;
    let mut lease = timeout_at(deadline.into(), pool.acquire_control())
        .await
        .map_err(|_| Error::Timeout(PUBLISH_OPERATION))?
        .map_err(db(PUBLISH_OPERATION))?;
    lease.set_deadline(deadline);
    Ok(lease)
}

async fn finish<T>(tx: Tx<'_>, result: Result<T, Error>) -> Result<T, Error> {
    match result {
        Ok(value) => tx
            .commit()
            .await
            .map(|()| value)
            .map_err(db(PUBLISH_OPERATION)),
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(rollback) => Err(Error::Rollback {
                cause: Box::new(cause),
                rollback,
            }),
        },
    }
}

fn db(operation: &'static str) -> impl FnOnce(postgres::Error) -> Error {
    move |source| Error::Db { operation, source }
}

async fn publish_tx(
    tx: &Tx<'_>,
    prepared: &Prepared,
    contract: &'static JobContract,
    terminal: Terminal<'_>,
) -> Result<PublishResult, Error> {
    let fence = verify(tx, prepared, contract).await?;
    let rows = tx
        .query(&PUBLISH_SET, &[&Json(prepared.observations_json())])
        .await
        .map_err(db("publish source observation batch: execute set"))?;
    let result = collect(&rows, prepared.len())?;
    let proof = prepared.lease();
    match terminal {
        _ if result.has_collision() => {
            complete_lease_with_error(fence, &collision_diagnostic()).await
        }
        Terminal::Complete => complete_lease(fence).await,
        Terminal::Defer(input) => defer_lease(tx, proof, input).await,
    }
    .map_err(Error::Lease)?;
    Ok(result)
}

fn collision_diagnostic() -> FailureDiagnostic {
    FailureDiagnostic::storable(DurableTuple::OBSERVATION_COLLISION, COLLISION_DETAIL)
}

async fn verify<'a, 'b>(
    tx: &'a Tx<'b>,
    prepared: &'a Prepared,
    contract: &JobContract,
) -> Result<VerifiedFence<'a, 'b>, Error> {
    let operation = "verify current collection projection";
    let projection = tx
        .query_opt(&LOCK_PROJECTION, &[])
        .await
        .map_err(db(operation))?;
    let subject = lock_fence(tx, prepared.lease(), contract).await?;
    if projection.is_none() {
        return Err(Error::Revoked(Revoked::ProjectionStale));
    }
    let fence = verify_membership(tx, prepared.lease(), contract)
        .await
        .map_err(Error::Lease)?;
    verify_emissions(prepared, contract, &subject)?;
    verify_targets(tx, prepared).await?;
    verify_contracts(tx, prepared).await?;
    Ok(fence)
}

async fn lock_fence(
    tx: &Tx<'_>,
    proof: &LeaseProof,
    contract: &JobContract,
) -> Result<String, Error> {
    let operation = "verify collection job fence";
    let scheduled_for = SystemTime::from(proof.scheduled_for.get());
    let row = tx
        .query_opt(
            &LOCK_FENCE,
            &[
                &proof.job_key,
                &proof.owner_instance,
                &proof.fence_epoch,
                &proof.projection_generation,
                &scheduled_for,
            ],
        )
        .await
        .map_err(db(operation))?
        .ok_or(Error::Revoked(Revoked::FenceLost))?;
    let fence = Fence::read(&row).map_err(db(operation))?;
    if fence.matches(proof, contract) {
        Ok(fence.subject)
    } else {
        Err(Error::Revoked(Revoked::FenceLost))
    }
}

struct Fence {
    provider: String,
    kind: String,
    class: String,
    subject: String,
}

impl Fence {
    fn read(row: &Row) -> Result<Self, postgres::Error> {
        Ok(Self {
            provider: column(row, 0)?,
            kind: column(row, 1)?,
            class: column(row, 2)?,
            subject: column(row, 3)?,
        })
    }

    fn matches(&self, proof: &LeaseProof, contract: &JobContract) -> bool {
        let lease_subject = match (contract.membership(), contract.lease_subject()) {
            (JobMembership::ExactSubject, Some(subject)) => subject == self.subject,
            _ => true,
        };
        self.kind == proof.collection_job_kind
            && self.provider == contract.provider().as_str()
            && self.class == contract.class().as_str()
            && lease_subject
    }
}

fn verify_emissions(
    prepared: &Prepared,
    contract: &JobContract,
    subject: &str,
) -> Result<(), Error> {
    let exact = contract.membership() == JobMembership::ExactSubject;
    let foreign = prepared.kinds_and_subjects().any(|(kind, observed)| {
        !contract.emissions().contains(&kind) || (exact && observed != subject)
    });
    if foreign || prepared.provider() != contract.provider() {
        return Err(Error::Revoked(Revoked::TargetDisabled));
    }
    Ok(())
}

async fn verify_targets(tx: &Tx<'_>, prepared: &Prepared) -> Result<(), Error> {
    let operation = "verify collection targets";
    let row = tx
        .query_one(
            &TARGETS_ENABLED,
            &[
                &prepared.lease().projection_generation,
                &prepared.subjects(),
                &prepared.kinds(),
            ],
        )
        .await
        .map_err(db(operation))?;
    if column::<bool>(&row, 0).map_err(db(operation))? {
        Ok(())
    } else {
        Err(Error::Revoked(Revoked::TargetDisabled))
    }
}

async fn verify_contracts(tx: &Tx<'_>, prepared: &Prepared) -> Result<(), Error> {
    let operation = "verify current observation contracts";
    let row = tx
        .query_one(&CONTRACTS_CURRENT, &[&Json(prepared.contracts_json())])
        .await
        .map_err(db(operation))?;
    if column::<bool>(&row, 0).map_err(db(operation))? {
        Ok(())
    } else {
        Err(Error::StaleContract)
    }
}

fn collect(rows: &[Row], want: usize) -> Result<PublishResult, Error> {
    let mut slots: Vec<Option<Published>> = vec![None; want];
    for row in rows {
        let (ordinal, published) = SetRow::read(row)?.published()?;
        let slot = slots
            .get_mut(ordinal)
            .filter(|slot| slot.is_none())
            .ok_or(Error::InvalidResult("invalid set result"))?;
        *slot = Some(published);
    }
    let results = slots
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(Error::InvalidResult("incomplete set result"))?;
    Ok(PublishResult {
        results,
        encoded_bytes: 0,
    })
}

struct SetRow {
    ordinal: i32,
    observation_id: i64,
    collision: bool,
    existed: bool,
    advanced: bool,
    previous: Option<SystemTime>,
    accepted: SystemTime,
}

impl SetRow {
    fn read(row: &Row) -> Result<Self, Error> {
        let read = || -> Result<Self, postgres::Error> {
            Ok(Self {
                ordinal: column(row, 0)?,
                observation_id: column(row, 1)?,
                collision: column(row, 2)?,
                existed: column(row, 3)?,
                advanced: column(row, 4)?,
                previous: column(row, 5)?,
                accepted: column(row, 6)?,
            })
        };
        read().map_err(db("publish source observation batch: scan set result"))
    }

    fn published(self) -> Result<(usize, Published), Error> {
        let outcome = match (self.collision, self.existed) {
            (true, _) => Outcome::Collision,
            (false, true) => Outcome::Duplicate,
            (false, false) => Outcome::Inserted,
        };
        let accepted_interval = self.previous.filter(|_| self.advanced).map(|previous| {
            let elapsed = self.accepted.duration_since(previous).unwrap_or_default();
            Duration::from_millis(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        });
        let ordinal = usize::try_from(self.ordinal).ok();
        match ordinal {
            Some(ordinal)
                if self.observation_id > 0
                    && !(accepted_interval.is_some() && outcome == Outcome::Collision) =>
            {
                Ok((
                    ordinal,
                    Published {
                        observation_id: self.observation_id,
                        outcome,
                        accepted_interval,
                    },
                ))
            }
            _ => Err(Error::InvalidResult("invalid set result")),
        }
    }
}
