use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, ObservationKind as Kind,
};
use hololive_shared::postgres::{Querier, Row, Statement, Tx};
use hololive_shared::rfc3339::Timestamp;

use super::repository::{Lane, finish, lock_projection_guard, timestamp};
use super::{
    Error, JobLease, JobSpec, Repository, cadence_kinds, exact_subject, job_key, verify_membership,
};
use crate::collecterr::CollectError;
use crate::collection::{JobClass, JobContract, JobKind, JobMembership, Revoked, TargetSnapshot};
use crate::pgrow::column;

const CURRENT_GENERATION: Statement = Statement::asset(include_str!(
    "../../internal/runtime/joblease/queries/current_projection_generation.sql"
));
const SUBJECT_CANDIDATES: Statement = Statement::asset(include_str!(
    "../../internal/runtime/joblease/queries/subject_candidates_for_projection.sql"
));
const GLOBAL_CANDIDATES: Statement = Statement::asset(include_str!(
    "../../internal/runtime/joblease/queries/global_candidates_for_projection.sql"
));
const LOAD_EXACT: Statement = Statement::asset(include_str!(
    "../../internal/runtime/joblease/queries/load_exact.sql"
));
const LOAD_PROJECTION: Statement = Statement::asset(include_str!(
    "../../internal/runtime/joblease/queries/load_projection.sql"
));

const CANDIDATES_OPERATION: &str = "list collection job candidates";
const SNAPSHOT_OPERATION: &str = "read lease target roster";

#[derive(Clone, Copy, Debug)]
pub struct CandidateRequest<'a> {
    pub generation: i64,
    pub kind: JobKind,
    pub excluded: &'a [String],
    pub limit: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidatePage {
    pub jobs: Vec<JobSpec>,
    pub truncated: bool,
    pub next_due_at: Option<Timestamp>,
}

impl Repository {
    pub async fn current_projection_generation(&self) -> Result<i64, Error> {
        let operation = "load current collection projection";
        let lease = self
            .connect(Lane::Ordinary, self.config().db_timeout, operation)
            .await?;
        let row = lease
            .query_opt(&CURRENT_GENERATION, &[])
            .await
            .map_err(Error::db(operation))?
            .ok_or(Error::Revoked(Revoked::ProjectionStale))?;
        column(&row, 0).map_err(Error::db(operation))
    }

    pub async fn candidates_for_projection(
        &self,
        request: &CandidateRequest<'_>,
    ) -> Result<CandidatePage, Error> {
        let CandidateRequest {
            generation,
            kind,
            excluded,
            limit,
        } = *request;
        if generation <= 0 || limit == 0 || limit > self.config().acquisition_batch {
            return Err(Error::InvalidJob("generation or limit is outside bounds"));
        }
        let excluded = normalize_excluded(excluded, self.config().queue_capacity)?;
        let lease = self
            .connect(
                Lane::Ordinary,
                self.config().db_timeout,
                CANDIDATES_OPERATION,
            )
            .await?;
        let query = CandidateQuery {
            generation,
            kind,
            excluded,
        };
        let contract = kind.contract();
        if let (JobClass::Global, Some(subject)) = (contract.class(), contract.lease_subject()) {
            let rows = query.global(&lease, subject).await?;
            return page(kind, &rows, 1);
        }
        let rows = query.subjects(&lease, limit).await?;
        page(kind, &rows, limit)
    }
}

struct CandidateQuery<'a> {
    generation: i64,
    kind: JobKind,
    excluded: Vec<&'a str>,
}

impl CandidateQuery<'_> {
    async fn subjects(&self, q: &impl Querier, limit: usize) -> Result<Vec<Row>, Error> {
        let contract = self.kind.contract();
        let kinds = cadence_kinds(contract);
        let provider = contract.provider().as_str();
        let kind = self.kind.as_str();
        let limit =
            i32::try_from(limit).map_err(|_| Error::InvalidJob("limit is outside bounds"))?;
        q.query(
            &SUBJECT_CANDIDATES,
            &[
                &self.generation,
                &kinds,
                &provider,
                &kind,
                &self.excluded,
                &limit,
            ],
        )
        .await
        .map_err(Error::db("list collection job candidates: query targets"))
    }

    async fn global(&self, q: &impl Querier, subject: &str) -> Result<Vec<Row>, Error> {
        let contract = self.kind.contract();
        let kinds = cadence_kinds(contract);
        let exact = exact_subject(contract);
        let key =
            job_key(self.kind, subject).map_err(|error| contract_error(&error.to_string()))?;
        q.query(
            &GLOBAL_CANDIDATES,
            &[
                &self.generation,
                &kinds,
                &exact,
                &subject,
                &key,
                &self.excluded,
            ],
        )
        .await
        .map_err(Error::db(
            "list collection job candidates: query global target set",
        ))
    }
}

fn normalize_excluded(keys: &[String], capacity: usize) -> Result<Vec<&str>, Error> {
    let mut unique: Vec<&str> = keys.iter().map(String::as_str).collect();
    unique.sort_unstable();
    unique.dedup();
    if unique
        .iter()
        .any(|key| key.is_empty() || key.trim() != *key)
    {
        return Err(Error::InvalidJob("excluded job key is outside bounds"));
    }
    if unique.len() > capacity {
        return Err(Error::InvalidJob("excluded job keys exceed queue capacity"));
    }
    Ok(unique)
}

struct Candidate {
    current: bool,
    subject: Option<String>,
    min_interval_ms: Option<i64>,
    max_interval_ms: Option<i64>,
    next_due_at: Option<SystemTime>,
}

impl Candidate {
    fn read(row: &Row) -> Result<Self, Error> {
        let read = Error::db("list collection job candidates: scan target");
        let candidate = (|| {
            Ok(Self {
                current: column(row, 0)?,
                subject: column(row, 1)?,
                min_interval_ms: column(row, 2)?,
                max_interval_ms: column(row, 3)?,
                next_due_at: column(row, 4)?,
            })
        })();
        candidate.map_err(read)
    }

    fn spec(&self, kind: JobKind, subject: &str) -> Result<JobSpec, CollectError> {
        let minimum = self.min_interval_ms.unwrap_or_default();
        if minimum <= 0 {
            return Err(invariant(
                "list collection job candidates: target bundle has no poll interval",
            ));
        }
        if self.max_interval_ms != Some(minimum) {
            return Err(invariant(
                "list collection job candidates: target bundle has mixed poll intervals",
            ));
        }
        let interval = Duration::from_millis(minimum.unsigned_abs());
        JobSpec::new(kind, subject, interval).map_err(|error| invariant(&error.to_string()))
    }
}

fn page(kind: JobKind, rows: &[Row], limit: usize) -> Result<CandidatePage, Error> {
    let candidates = rows
        .iter()
        .map(Candidate::read)
        .collect::<Result<Vec<_>, _>>()?;
    let Some(last) = candidates.last() else {
        return Err(Error::Collect(invariant(
            "list collection job candidates: candidate page is missing projection status",
        )));
    };
    if !last.current {
        return Err(Error::Revoked(Revoked::ProjectionStale));
    }
    let next_due_at = last.next_due_at.map(timestamp).transpose()?;
    let mut jobs = Vec::new();
    let mut failures = Vec::new();
    for candidate in &candidates {
        let Some(subject) = candidate
            .subject
            .as_deref()
            .filter(|subject| !subject.is_empty())
        else {
            continue;
        };
        if !candidate.current {
            continue;
        }
        match candidate.spec(kind, subject) {
            Ok(spec) => jobs.push(spec),
            Err(failure) => failures.push(failure),
        }
    }
    if let Some(first) = failures.first() {
        return Err(contract_error(&summarize(first, failures.len())));
    }
    let truncated = jobs.len() > limit;
    jobs.truncate(limit);
    Ok(CandidatePage {
        jobs,
        truncated,
        next_due_at,
    })
}

fn summarize(first: &CollectError, count: usize) -> String {
    if count == 1 {
        first.to_string()
    } else {
        format!("{first} (and {} more rows)", count - 1)
    }
}

fn invariant(message: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::InternalInvariant,
        FailureClass::Internal,
        message,
    )
}

fn contract_error(message: &str) -> Error {
    Error::CandidateContract(invariant(message))
}

impl JobLease {
    pub async fn load_targets(&self, max_roster_rows: usize) -> Result<TargetSnapshot, Error> {
        if max_roster_rows == 0 {
            return Err(Error::Collect(invariant(
                "target snapshot request is invalid",
            )));
        }
        let budget = self.repository.config().db_timeout;
        let mut lease = self
            .repository
            .connect(Lane::Ordinary, budget, SNAPSHOT_OPERATION)
            .await?;
        let tx = lease
            .transaction()
            .await
            .map_err(Error::db(SNAPSHOT_OPERATION))?;
        let result = self.snapshot_tx(&tx, max_roster_rows).await;
        finish(tx, result, SNAPSHOT_OPERATION).await
    }

    async fn snapshot_tx(
        &self,
        tx: &Tx<'_>,
        max_roster_rows: usize,
    ) -> Result<TargetSnapshot, Error> {
        let current = lock_projection_guard(tx).await?;
        let contract = self.spec.contract();
        let _ = verify_membership(tx, &self.proof, contract).await?;
        let snapshot = Snapshot {
            current: current.ok_or(Error::Revoked(Revoked::ProjectionStale))?,
            acquired: self.proof.projection_generation,
            contract,
            max_roster_rows,
        };
        match contract.membership() {
            JobMembership::ExactSubject => snapshot.exact(tx, self.spec.subject()).await,
            JobMembership::CurrentProjection => snapshot.projection(tx).await,
        }
    }
}

struct Snapshot {
    current: i64,
    acquired: i64,
    contract: &'static JobContract,
    max_roster_rows: usize,
}

impl Snapshot {
    fn names(&self) -> Vec<&'static str> {
        self.contract
            .requested_kinds()
            .iter()
            .map(|kind| kind.as_str())
            .collect()
    }

    fn kind(&self, row: &Row) -> Result<Kind, Error> {
        let current: bool = column(row, 1).map_err(Error::db(SNAPSHOT_OPERATION))?;
        if !current {
            return Err(Error::Revoked(Revoked::ProjectionStale));
        }
        let name: String = column(row, 0).map_err(Error::db(SNAPSHOT_OPERATION))?;
        self.contract
            .requested_kinds()
            .iter()
            .copied()
            .find(|kind| kind.as_str() == name)
            .ok_or_else(|| {
                Error::Collect(invariant("target snapshot returned an unrequested kind"))
            })
    }

    async fn exact(&self, tx: &Tx<'_>, subject: &str) -> Result<TargetSnapshot, Error> {
        let rows = tx
            .query(&LOAD_EXACT, &[&self.current, &self.names(), &subject])
            .await
            .map_err(Error::db("load exact target snapshot: query targets"))?;
        let mut enabled = BTreeMap::new();
        for row in &rows {
            let kind = self.kind(row)?;
            let on: bool = column(row, 2).map_err(Error::db(SNAPSHOT_OPERATION))?;
            if enabled.insert(kind, on).is_some() {
                return Err(Error::Collect(invariant(
                    "exact target snapshot returned a duplicate kind",
                )));
            }
        }
        if enabled.values().filter(|on| **on).count() > self.max_roster_rows {
            return Err(Error::Collect(roster_too_large()));
        }
        if enabled.len() != self.contract.requested_kinds().len() {
            return Err(Error::Collect(invariant(
                "exact target snapshot row count does not match requested kinds",
            )));
        }
        TargetSnapshot::exact(
            self.acquired,
            subject,
            self.contract.requested_kinds(),
            &enabled,
        )
        .map_err(Error::Collect)
    }

    async fn projection(&self, tx: &Tx<'_>) -> Result<TargetSnapshot, Error> {
        let cap = i32::try_from(self.max_roster_rows)
            .map_err(|_| Error::Collect(invariant("target snapshot request is invalid")))?;
        let rows = tx
            .query(&LOAD_PROJECTION, &[&self.current, &self.names(), &cap])
            .await
            .map_err(Error::db("load projection target snapshot: query targets"))?;
        let mut values: BTreeMap<Kind, Vec<String>> = BTreeMap::new();
        for row in &rows {
            let kind = self.kind(row)?;
            let subject: Option<String> = column(row, 2).map_err(Error::db(SNAPSHOT_OPERATION))?;
            values.entry(kind).or_default().extend(subject);
        }
        TargetSnapshot::projection(
            self.acquired,
            self.contract.requested_kinds(),
            values,
            self.max_roster_rows,
        )
        .map_err(Error::Collect)
    }
}

fn roster_too_large() -> CollectError {
    CollectError::new(
        CollectionErrorCode::TargetRosterTooLarge,
        FailureClass::ResourceLimit,
        "target roster exceeds configured limit",
    )
}
