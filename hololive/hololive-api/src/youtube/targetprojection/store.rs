use std::time::SystemTime;

use hololive_shared::postgres::{self, FromSql, Querier, Row, Statement, Tx};

use super::normalize::poll_interval_ms;
use super::{Error, TargetReason, TargetSpec, parse_kind};

const ACTIVATE_STAGING: Statement =
    Statement::asset(include_str!("queries/activate_staging_generation.sql"));
const DELETE_REASONS: Statement = Statement::asset(include_str!("queries/delete_reasons.sql"));
const EXTEND_VALIDITY: Statement =
    Statement::asset(include_str!("queries/extend_generation_validity.sql"));
const EXTEND_TARGETS: Statement = Statement::asset(include_str!("queries/extend_targets.sql"));
const INSERT_REASONS: Statement = Statement::asset(include_str!("queries/insert_reasons.sql"));
const INSERT_STAGING: Statement =
    Statement::asset(include_str!("queries/insert_staging_generation.sql"));
const INSERT_TARGETS: Statement = Statement::asset(include_str!("queries/insert_targets.sql"));
pub(super) const LOAD_REASONS: Statement =
    Statement::asset(include_str!("queries/load_reasons.sql"));
pub(super) const LOAD_TARGETS: Statement =
    Statement::asset(include_str!("queries/load_targets.sql"));
const LIMIT_LOCK_WAIT: Statement = Statement::asset(include_str!("queries/limit_lock_wait.sql"));
const LOCK_CURRENT: Statement =
    Statement::asset(include_str!("queries/lock_current_generation.sql"));
pub(super) const LOCK_GUARD: Statement =
    Statement::asset(include_str!("queries/lock_projection_guard.sql"));
const RETIRE_CURRENT: Statement =
    Statement::asset(include_str!("queries/retire_current_generation.sql"));

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Current {
    pub(super) generation: i64,
    pub(super) row_count: i32,
    pub(super) sha256: String,
    pub(super) version: String,
}

pub(super) struct Validity {
    pub(super) valid_until: SystemTime,
    pub(super) now: SystemTime,
}

fn column<'a, T: FromSql<'a>>(
    row: &'a Row,
    index: usize,
    action: &'static str,
) -> Result<T, Error> {
    row.try_get(index)
        .map_err(|source| Error::query(action)(postgres::Error::Db(source)))
}

pub(super) async fn lock_guard(tx: &Tx<'_>) -> Result<(), Error> {
    tx.execute(&LIMIT_LOCK_WAIT, &[])
        .await
        .map_err(Error::query(
            "refresh youtube target projection: limit lock wait",
        ))?;
    tx.execute(&LOCK_GUARD, &[])
        .await
        .map(drop)
        .map_err(Error::query(
            "refresh youtube target projection: lock projection guard",
        ))
}

pub(super) async fn lock_current(tx: &Tx<'_>) -> Result<Option<Current>, Error> {
    const ACTION: &str = "refresh youtube target projection: lock current generation";
    let Some(row) = tx
        .query_opt(&LOCK_CURRENT, &[])
        .await
        .map_err(Error::query(ACTION))?
    else {
        return Ok(None);
    };
    Ok(Some(Current {
        generation: column(&row, 0, ACTION)?,
        row_count: column(&row, 1, ACTION)?,
        sha256: column(&row, 2, ACTION)?,
        version: column(&row, 3, ACTION)?,
    }))
}

pub(super) async fn extend_targets(
    tx: &Tx<'_>,
    generation: i64,
    targets: &[TargetSpec],
) -> Result<bool, Error> {
    if targets.is_empty() {
        return Ok(false);
    }
    let subjects: Vec<&str> = targets
        .iter()
        .map(|target| target.subject_key.as_str())
        .collect();
    let kinds: Vec<&str> = targets.iter().map(|target| target.kind.as_str()).collect();
    let not_before: Vec<Option<SystemTime>> =
        targets.iter().map(|target| target.not_before).collect();
    let changed = tx
        .execute(
            &EXTEND_TARGETS,
            &[&generation, &subjects, &kinds, &not_before],
        )
        .await
        .map_err(Error::query(
            "refresh youtube target projection: extend targets",
        ))?;
    Ok(changed > 0)
}

pub(super) async fn extend_validity(
    tx: &Tx<'_>,
    generation: i64,
    validity: &Validity,
    eligibility_changed: bool,
) -> Result<String, Error> {
    const ACTION: &str = "refresh youtube target projection: extend generation validity";
    let row = tx
        .query_one(
            &EXTEND_VALIDITY,
            &[
                &generation,
                &validity.valid_until,
                &eligibility_changed,
                &validity.now,
            ],
        )
        .await
        .map_err(Error::query(ACTION))?;
    column(&row, 0, ACTION)
}

pub(super) async fn replace_reasons_if_changed(
    tx: &Tx<'_>,
    generation: i64,
    reasons: &[TargetReason],
) -> Result<(), Error> {
    if load_reasons(tx, generation).await? == reasons {
        return Ok(());
    }
    tx.execute(&DELETE_REASONS, &[&generation])
        .await
        .map_err(Error::query(
            "refresh youtube target projection: replace reasons",
        ))?;
    insert_reasons(tx, generation, reasons).await
}

pub(super) async fn insert_staging(
    tx: &Tx<'_>,
    row_count: usize,
    sha256: &str,
    validity: &Validity,
) -> Result<i64, Error> {
    const ACTION: &str = "refresh youtube target projection: insert staging generation";
    let row_count = i32::try_from(row_count).unwrap_or(i32::MAX);
    let row = tx
        .query_one(
            &INSERT_STAGING,
            &[&row_count, &sha256, &validity.valid_until, &validity.now],
        )
        .await
        .map_err(Error::query(ACTION))?;
    column(&row, 0, ACTION)
}

pub(super) async fn insert_targets(
    tx: &Tx<'_>,
    generation: i64,
    previous: Option<i64>,
    targets: &[TargetSpec],
) -> Result<(), Error> {
    if targets.is_empty() {
        return Ok(());
    }
    let subjects: Vec<&str> = targets
        .iter()
        .map(|target| target.subject_key.as_str())
        .collect();
    let kinds: Vec<&str> = targets.iter().map(|target| target.kind.as_str()).collect();
    let priorities: Vec<i16> = targets.iter().map(|target| target.priority).collect();
    let intervals: Vec<i64> = targets
        .iter()
        .map(|target| poll_interval_ms(target.poll_interval))
        .collect();
    let enabled: Vec<bool> = targets.iter().map(|target| target.enabled).collect();
    let not_before: Vec<Option<SystemTime>> =
        targets.iter().map(|target| target.not_before).collect();
    tx.execute(
        &INSERT_TARGETS,
        &[
            &generation,
            &subjects,
            &kinds,
            &priorities,
            &intervals,
            &enabled,
            &previous,
            &not_before,
        ],
    )
    .await
    .map(drop)
    .map_err(Error::query(
        "refresh youtube target projection: insert targets",
    ))
}

pub(super) async fn insert_reasons(
    tx: &Tx<'_>,
    generation: i64,
    reasons: &[TargetReason],
) -> Result<(), Error> {
    if reasons.is_empty() {
        return Ok(());
    }
    let subjects: Vec<&str> = reasons
        .iter()
        .map(|reason| reason.subject_key.as_str())
        .collect();
    let kinds: Vec<&str> = reasons.iter().map(|reason| reason.kind.as_str()).collect();
    let reason_kinds: Vec<&str> = reasons
        .iter()
        .map(|reason| reason.reason_kind.as_str())
        .collect();
    let reason_keys: Vec<&str> = reasons
        .iter()
        .map(|reason| reason.reason_key.as_str())
        .collect();
    tx.execute(
        &INSERT_REASONS,
        &[&generation, &subjects, &kinds, &reason_kinds, &reason_keys],
    )
    .await
    .map(drop)
    .map_err(Error::query(
        "refresh youtube target projection: insert reasons",
    ))
}

pub(super) async fn retire_current(tx: &Tx<'_>, generation: i64) -> Result<(), Error> {
    tx.execute(&RETIRE_CURRENT, &[&generation])
        .await
        .map(drop)
        .map_err(Error::query(
            "refresh youtube target projection: retire current generation",
        ))
}

pub(super) async fn activate_staging(
    tx: &Tx<'_>,
    generation: i64,
    now: SystemTime,
) -> Result<String, Error> {
    const ACTION: &str = "refresh youtube target projection: activate staging generation";
    let row = tx
        .query_one(&ACTIVATE_STAGING, &[&generation, &now])
        .await
        .map_err(Error::query(ACTION))?;
    column(&row, 0, ACTION)
}

pub(super) async fn load_targets(
    tx: &impl Querier,
    generation: i64,
) -> Result<Vec<TargetSpec>, Error> {
    const ACTION: &str = "refresh youtube target projection: verify target rows";
    let rows = tx
        .query(&LOAD_TARGETS, &[&generation])
        .await
        .map_err(Error::query(ACTION))?;
    rows.iter()
        .map(|row| {
            let interval: i64 = column(row, 3, ACTION)?;
            Ok(TargetSpec {
                subject_key: column(row, 0, ACTION)?,
                kind: parse_kind(column(row, 1, ACTION)?)?,
                priority: column(row, 2, ACTION)?,
                poll_interval: std::time::Duration::from_millis(
                    u64::try_from(interval).unwrap_or_default(),
                ),
                enabled: column(row, 4, ACTION)?,
                not_before: None,
            })
        })
        .collect()
}

pub(super) async fn load_reasons(
    tx: &impl Querier,
    generation: i64,
) -> Result<Vec<TargetReason>, Error> {
    const ACTION: &str = "refresh youtube target projection: load reasons";
    let rows = tx
        .query(&LOAD_REASONS, &[&generation])
        .await
        .map_err(Error::query(ACTION))?;
    rows.iter()
        .map(|row| {
            Ok(TargetReason {
                subject_key: column(row, 0, ACTION)?,
                kind: parse_kind(column(row, 1, ACTION)?)?,
                reason_kind: column(row, 2, ACTION)?,
                reason_key: column(row, 3, ACTION)?,
            })
        })
        .collect()
}
