use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use hololive_collector_core::collecterr::sanitize_detail;
use hololive_collector_core::collection::{DeferCollectionInput, JobContract, Revoked};
use hololive_collector_core::pgrow::column;
use hololive_db::postgres::{Lease, Pool, Querier, Row, Statement, Template, ToSql, Tx};
use hololive_model::contracts::sourceobservation::{
    FailureDiagnostic, LeaseProof, TerminalTransition,
};
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;
use tokio::time::timeout_at;

use super::{
    config::Config,
    error::Error,
    job::{JobSpec, cadence_kinds, exact_subject, membership_kinds},
    release::{ReleaseReason, release_jitter},
};

pub const MAX_OWNER_BYTES: usize = 128;

const LOCK_PROJECTION_GUARD: Statement =
    Statement::asset(include_str!("queries/lock_projection_guard_share.sql"));
const LEASE_MEMBERSHIP: Statement =
    Statement::asset(include_str!("queries/lease_membership_query.sql"));
const LOCK_ACTIVE_LEASE: Statement =
    Statement::asset(include_str!("queries/lock_active_lease.sql"));
const RENEW: Statement = Statement::asset(include_str!("queries/renew_tx.sql"));
const COMPLETE: Statement = Statement::asset(include_str!("queries/complete_current_lease.sql"));
const COMPLETE_WITH_ERROR: Statement = Statement::asset(include_str!(
    "queries/complete_current_lease_with_error.sql"
));
const DEFER: Statement = Statement::asset(include_str!("queries/defer.sql"));
const RELEASE: Statement = Statement::asset(include_str!("queries/release.sql"));
const RELEASE_SUPERSEDED: Statement = Statement::asset(include_str!(
    "queries/repository_lease_release_superseded.sql"
));
const INITIALIZE: Statement =
    Statement::asset(include_str!("queries/repository_lease_initialize.sql"));
const BUNDLE: Template = Template::asset(include_str!("queries/repository_target_bundle.sql"));
const ACQUIRE: Template = Template::asset(include_str!("queries/repository_lease_acquire.sql.tpl"));

const ACQUIRE_OPERATION: &str = "acquire collection job lease";
const RENEW_OPERATION: &str = "renew collection job lease";
const COMPLETE_OPERATION: &str = "complete current collection job lease";
const DEFER_OPERATION: &str = "defer collection job lease";
const RELEASE_OPERATION: &str = "release collection job lease";

#[derive(Clone, Copy)]
pub enum Lane {
    Ordinary,
    Control,
}

struct Inner {
    pool: Pool,
    config: Config,
    acquire_kinds: Statement,
    acquire_exact: Statement,
}

#[derive(Clone)]
pub struct Repository(Arc<Inner>);

impl Repository {
    pub fn new(pool: Pool, config: Config) -> Result<Self, Error> {
        config.validate()?;
        let acquire = |filter: &'static str| {
            let bundle = BUNDLE.with_token("{{subject_filter}}", filter).finish();
            ACQUIRE.fill("{{bundle}}", &bundle)
        };
        Ok(Self(Arc::new(Inner {
            pool,
            config,
            acquire_kinds: acquire("TRUE"),
            acquire_exact: acquire("subject_key = $4"),
        })))
    }

    pub fn config(&self) -> &Config {
        &self.0.config
    }

    pub(super) fn connect(
        &self,
        lane: Lane,
        budget: Duration,
        operation: &'static str,
    ) -> impl Future<Output = Result<Lease, Error>> {
        connect(&self.0.pool, lane, budget, operation)
    }

    pub async fn acquire(&self, spec: &JobSpec, owner: &str) -> Result<JobLease, Error> {
        let owner = owner_instance(owner)?;
        let budget = self.0.config.db_timeout;
        let mut lease = self
            .connect(Lane::Ordinary, budget, ACQUIRE_OPERATION)
            .await?;
        let tx = lease
            .transaction()
            .await
            .map_err(Error::db(ACQUIRE_OPERATION))?;
        let result = self.acquire_tx(&tx, spec, owner).await;
        let proof = finish(tx, result, ACQUIRE_OPERATION).await?;
        Ok(JobLease {
            repository: self.clone(),
            spec: spec.clone(),
            proof,
        })
    }

    async fn acquire_tx(
        &self,
        tx: &Tx<'_>,
        spec: &JobSpec,
        owner: &str,
    ) -> Result<LeaseProof, Error> {
        let generation = lock_projection_guard(tx)
            .await?
            .ok_or(Error::Revoked(Revoked::ProjectionStale))?;
        let contract = spec.contract();
        let exact = exact_subject(contract);
        let statement = if exact {
            &self.0.acquire_exact
        } else {
            &self.0.acquire_kinds
        };
        let ttl = millis(self.0.config.lease_ttl);
        let request = AcquireRequest {
            generation,
            cadence: cadence_kinds(contract),
            members: membership_kinds(contract),
            subject: spec.subject(),
            key: spec.key(),
            owner,
            interval: spec.poll_interval_ms(),
            ttl,
            exact,
            provider: contract.provider().as_str(),
            class: contract.class().into_str(),
            kind: spec.kind().into_str(),
        };
        let row = tx
            .query_one(statement, &request.params())
            .await
            .map_err(Error::db(ACQUIRE_OPERATION))?;
        Bundle::read(&row)?.admit(spec)?;
        let acquired = Acquired::read(&row)?;
        let mut proof = acquired.proof;
        if acquired.created {
            proof.scheduled_for = initialize(tx, &proof, ttl).await?;
        }
        acquired.identity.verify(&request)?;
        Ok(proof)
    }
}

pub async fn connect(
    pool: &Pool,
    lane: Lane,
    budget: Duration,
    operation: &'static str,
) -> Result<Lease, Error> {
    let deadline = Instant::now() + budget;
    let acquired = match lane {
        Lane::Ordinary => timeout_at(deadline.into(), pool.acquire()).await,
        Lane::Control => timeout_at(deadline.into(), pool.acquire_control()).await,
    };
    let mut lease = acquired
        .map_err(|_| Error::Timeout(operation))?
        .map_err(Error::db(operation))?;
    lease.set_deadline(deadline);
    Ok(lease)
}

struct AcquireRequest<'a> {
    generation: i64,
    cadence: Vec<&'static str>,
    members: Vec<&'static str>,
    subject: &'a str,
    key: &'a str,
    owner: &'a str,
    interval: i64,
    ttl: i64,
    exact: bool,
    provider: &'static str,
    class: &'static str,
    kind: &'static str,
}

impl AcquireRequest<'_> {
    fn params(&self) -> [&(dyn ToSql + Sync); 12] {
        [
            &self.generation,
            &self.cadence,
            &self.members,
            &self.subject,
            &self.key,
            &self.owner,
            &self.interval,
            &self.ttl,
            &self.exact,
            &self.provider,
            &self.class,
            &self.kind,
        ]
    }
}

struct Bundle {
    target_count: i64,
    min_interval_ms: i64,
    max_interval_ms: i64,
    admissible_count: i64,
    member_count: i64,
    members_proven: bool,
    current: bool,
}

impl Bundle {
    fn read(row: &Row) -> Result<Self, Error> {
        let read = |index| column::<i64>(row, index).map_err(Error::db(ACQUIRE_OPERATION));
        Ok(Self {
            target_count: read(0)?,
            min_interval_ms: read(1)?,
            max_interval_ms: read(2)?,
            admissible_count: read(3)?,
            member_count: read(4)?,
            members_proven: column(row, 5).map_err(Error::db(ACQUIRE_OPERATION))?,
            current: column(row, 6).map_err(Error::db(ACQUIRE_OPERATION))?,
        })
    }

    fn admit(&self, spec: &JobSpec) -> Result<(), Error> {
        if !self.current {
            return Err(Error::Revoked(Revoked::ProjectionStale));
        }
        if self.target_count == 0 {
            return Err(Error::Revoked(Revoked::TargetDisabled));
        }
        if self.min_interval_ms <= 0
            || self.min_interval_ms != self.max_interval_ms
            || self.min_interval_ms != spec.poll_interval_ms()
        {
            return Err(Error::InvalidJob("target cadence does not match job"));
        }
        if self.admissible_count == 0 {
            return Err(Error::NotAcquired);
        }
        if !self.members_proven
            || self.member_count < self.target_count
            || i32::try_from(self.member_count).is_err()
        {
            return Err(Error::InvalidJob("current target membership is unproven"));
        }
        Ok(())
    }
}

impl Acquired {
    fn read(row: &Row) -> Result<Self, Error> {
        let text =
            |index| column::<Option<String>>(row, index).map_err(Error::db(ACQUIRE_OPERATION));
        let Some(job_key) = text(7)? else {
            return Err(Error::NotAcquired);
        };
        let number =
            |index| column::<Option<i64>>(row, index).map_err(Error::db(ACQUIRE_OPERATION));
        let scheduled =
            column::<Option<SystemTime>>(row, 15).map_err(Error::db(ACQUIRE_OPERATION))?;
        let identity = Identity {
            provider: text(8)?.unwrap_or_default(),
            class: text(9)?.unwrap_or_default(),
            kind: text(10)?.unwrap_or_default(),
            subject: text(11)?.unwrap_or_default(),
        };
        let proof = LeaseProof {
            job_key,
            collection_job_kind: identity.kind.clone(),
            owner_instance: text(12)?.unwrap_or_default(),
            fence_epoch: number(13)?.unwrap_or_default(),
            projection_generation: number(14)?.unwrap_or_default(),
            scheduled_for: timestamp(scheduled.unwrap_or(SystemTime::UNIX_EPOCH))?,
        };
        Ok(Self {
            proof,
            identity,
            created: column(row, 16).map_err(Error::db(ACQUIRE_OPERATION))?,
        })
    }
}

struct Acquired {
    proof: LeaseProof,
    identity: Identity,
    created: bool,
}

struct Identity {
    provider: String,
    class: String,
    kind: String,
    subject: String,
}

impl Identity {
    fn verify(&self, request: &AcquireRequest<'_>) -> Result<(), Error> {
        if self.provider != request.provider
            || self.class != request.class
            || self.kind != request.kind
            || self.subject != request.subject
        {
            return Err(Error::InvalidJob("job key is bound to another identity"));
        }
        Ok(())
    }
}

pub async fn lock_projection_guard(q: &impl Querier) -> Result<Option<i64>, Error> {
    let operation = "lock current collection projection";
    let row = q
        .query_opt(&LOCK_PROJECTION_GUARD, &[])
        .await
        .map_err(Error::db(operation))?;
    row.map(|row| column(&row, 0).map_err(Error::db(operation)))
        .transpose()
}

async fn initialize(tx: &Tx<'_>, proof: &LeaseProof, ttl: i64) -> Result<Timestamp, Error> {
    let operation = "acquire collection job lease: initialize created lease";
    let row = tx
        .query_one(
            &INITIALIZE,
            &[
                &proof.job_key,
                &proof.owner_instance,
                &proof.fence_epoch,
                &proof.projection_generation,
                &ttl,
            ],
        )
        .await
        .map_err(Error::db(operation))?;
    timestamp(column(&row, 0).map_err(Error::db(operation))?)
}

pub async fn finish<T>(
    tx: Tx<'_>,
    result: Result<T, Error>,
    operation: &'static str,
) -> Result<T, Error> {
    match result {
        Ok(value) => tx
            .commit()
            .await
            .map(|()| value)
            .map_err(Error::db(operation)),
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(rollback) => Err(Error::Rollback {
                cause: Box::new(cause),
                rollback,
            }),
        },
    }
}

#[derive(Clone)]
pub struct JobLease {
    pub(super) repository: Repository,
    pub(super) spec: JobSpec,
    pub(super) proof: LeaseProof,
}

impl JobLease {
    pub const fn proof(&self) -> &LeaseProof {
        &self.proof
    }

    pub const fn spec(&self) -> &JobSpec {
        &self.spec
    }

    pub async fn renew(&self) -> Result<(), Error> {
        let budget = self.repository.0.config.renew_timeout;
        let mut lease = self
            .repository
            .connect(Lane::Control, budget, RENEW_OPERATION)
            .await?;
        let tx = lease
            .transaction()
            .await
            .map_err(Error::db(RENEW_OPERATION))?;
        let result = self.renew_tx(&tx).await;
        finish(tx, result, RENEW_OPERATION).await
    }

    async fn renew_tx(&self, tx: &Tx<'_>) -> Result<(), Error> {
        lock_active_lease(tx, &self.proof).await?;
        let _ = verify_membership(tx, &self.proof, self.spec.contract()).await?;
        let fence = Fence::of(&self.proof);
        let ttl = millis(self.repository.0.config.lease_ttl);
        let row = tx
            .query_opt(&RENEW, &fence.with(&[&ttl]))
            .await
            .map_err(Error::db(RENEW_OPERATION))?;
        row.map(drop).ok_or(Error::Revoked(Revoked::FenceLost))
    }

    pub async fn complete_current(&self) -> Result<(), Error> {
        let budget = self.repository.0.config.db_timeout;
        let mut lease = self
            .repository
            .connect(Lane::Control, budget, COMPLETE_OPERATION)
            .await?;
        let tx = lease
            .transaction()
            .await
            .map_err(Error::db(COMPLETE_OPERATION))?;
        let result = self.complete_tx(&tx).await;
        finish(tx, result, COMPLETE_OPERATION).await
    }

    async fn complete_tx(&self, tx: &Tx<'_>) -> Result<(), Error> {
        lock_projection_guard(tx).await?;
        lock_active_lease(tx, &self.proof).await?;
        let fence = verify_membership(tx, &self.proof, self.spec.contract()).await?;
        complete_lease(fence).await
    }

    pub async fn defer(&self, input: &DeferCollectionInput) -> Result<(), Error> {
        let budget = self.repository.0.config.db_timeout;
        let lease = self
            .repository
            .connect(Lane::Control, budget, DEFER_OPERATION)
            .await?;
        defer_lease(&lease, &self.proof, input).await
    }

    pub async fn release(&self, reason: ReleaseReason) -> Result<(), Error> {
        let config = &self.repository.0.config;
        let lease = self
            .repository
            .connect(Lane::Control, config.db_timeout, RELEASE_OPERATION)
            .await?;
        let fence = Fence::of(&self.proof);
        let code = reason.code().as_str();
        let row = if reason == ReleaseReason::Superseded {
            lease
                .query_opt(&RELEASE_SUPERSEDED, &fence.with(&[&code]))
                .await
        } else {
            let jitter = release_jitter(
                &self.proof,
                config.min_release_jitter,
                config.max_release_jitter,
            );
            let delay = millis(jitter);
            lease
                .query_opt(&RELEASE, &fence.with(&[&delay, &code]))
                .await
        };
        row.map_err(Error::db(RELEASE_OPERATION))?
            .map(drop)
            .ok_or(Error::Revoked(Revoked::FenceLost))
    }
}

struct Fence<'a> {
    proof: &'a LeaseProof,
    scheduled_for: SystemTime,
}

impl<'a> Fence<'a> {
    fn of(proof: &'a LeaseProof) -> Self {
        Self {
            proof,
            scheduled_for: SystemTime::from(proof.scheduled_for.get()),
        }
    }

    fn with(&'a self, rest: &[&'a (dyn ToSql + Sync)]) -> Vec<&'a (dyn ToSql + Sync)> {
        let mut params: Vec<&(dyn ToSql + Sync)> = vec![
            &self.proof.job_key,
            &self.proof.owner_instance,
            &self.proof.fence_epoch,
            &self.proof.projection_generation,
            &self.scheduled_for,
        ];
        params.extend_from_slice(rest);
        params
    }
}

async fn lock_active_lease(tx: &Tx<'_>, proof: &LeaseProof) -> Result<(), Error> {
    let fence = Fence::of(proof);
    tx.query_opt(&LOCK_ACTIVE_LEASE, &fence.with(&[]))
        .await
        .map_err(Error::db("lock active collection job lease"))?
        .map(drop)
        .ok_or(Error::Revoked(Revoked::FenceLost))
}

#[must_use]
pub struct VerifiedFence<'a, 'b> {
    tx: &'a Tx<'b>,
    proof: &'a LeaseProof,
}

pub async fn verify_membership<'a, 'b>(
    tx: &'a Tx<'b>,
    proof: &'a LeaseProof,
    contract: &JobContract,
) -> Result<VerifiedFence<'a, 'b>, Error> {
    let operation = "verify collection lease membership";
    let fence = Fence::of(proof);
    let kinds = membership_kinds(contract);
    let exact = exact_subject(contract);
    let row = tx
        .query_opt(&LEASE_MEMBERSHIP, &fence.with(&[&kinds, &exact]))
        .await
        .map_err(Error::db(operation))?
        .ok_or(Error::Revoked(Revoked::FenceLost))?;
    if !column::<bool>(&row, 0).map_err(Error::db(operation))? {
        return Err(Error::Revoked(Revoked::ProjectionStale));
    }
    if !column::<bool>(&row, 1).map_err(Error::db(operation))? {
        return Err(Error::Revoked(Revoked::TargetDisabled));
    }
    Ok(VerifiedFence { tx, proof })
}

pub async fn complete_lease(fence: VerifiedFence<'_, '_>) -> Result<(), Error> {
    let query = Fence::of(fence.proof);
    fence
        .tx
        .query_opt(&COMPLETE, &query.with(&[]))
        .await
        .map_err(Error::db(COMPLETE_OPERATION))?
        .map(drop)
        .ok_or(Error::Revoked(Revoked::FenceLost))
}

pub async fn complete_lease_with_error(
    fence: VerifiedFence<'_, '_>,
    diagnostic: &FailureDiagnostic,
) -> Result<(), Error> {
    diagnostic
        .validate_for(TerminalTransition::CompleteWithError)
        .map_err(|_| Error::InvalidJob("diagnostic cannot complete a lease with an error"))?;
    let query = Fence::of(fence.proof);
    let code = diagnostic.code().as_str();
    let class = diagnostic.class().into_str();
    let detail = diagnostic.detail();
    fence
        .tx
        .query_opt(&COMPLETE_WITH_ERROR, &query.with(&[&code, &class, &detail]))
        .await
        .map_err(Error::db(
            "complete current collection job lease with error",
        ))?
        .map(drop)
        .ok_or(Error::Revoked(Revoked::FenceLost))
}

pub async fn defer_lease(
    q: &impl Querier,
    proof: &LeaseProof,
    input: &DeferCollectionInput,
) -> Result<(), Error> {
    let diagnostic = input.diagnostic();
    let code = diagnostic.code().as_str();
    let class = diagnostic.class().into_str();
    let sanitized = sanitize_detail(diagnostic.detail());
    let detail = if sanitized.trim().is_empty() {
        code
    } else {
        sanitized.as_str()
    };
    let schedule = input.schedule();
    let retry_at = SystemTime::from(schedule.instant().get());
    let minimum = millis(input.bounds().minimum());
    let maximum = millis(input.bounds().maximum());
    let not_before = schedule.is_not_before();
    let fence = Fence::of(proof);
    let rest: [&(dyn ToSql + Sync); 7] = [
        &retry_at,
        &code,
        &class,
        &detail,
        &minimum,
        &maximum,
        &not_before,
    ];
    q.query_opt(&DEFER, &fence.with(&rest))
        .await
        .map_err(Error::db(DEFER_OPERATION))?
        .map(drop)
        .ok_or(Error::Revoked(Revoked::FenceLost))
}

pub fn timestamp(at: SystemTime) -> Result<Timestamp, Error> {
    Timestamp::new(OffsetDateTime::from(at))
        .map(Timestamp::utc)
        .ok_or(Error::InvalidJob(
            "lease slot time is outside the supported range",
        ))
}

fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

pub fn owner_instance(owner: &str) -> Result<&str, Error> {
    let owner = owner.trim();
    if owner.is_empty() || owner.len() > MAX_OWNER_BYTES {
        return Err(Error::InvalidJob("owner is outside bounds"));
    }
    Ok(owner)
}
