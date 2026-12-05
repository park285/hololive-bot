use std::collections::HashSet;
use std::fmt;
use std::time::{Duration, Instant, SystemTime};

use hololive_shared::contracts::alarm::GradeRegion;
use hololive_shared::contracts::eventgrade::{
    self as contract, Binding, CatalogObservation, Chapter, CutoffObservation,
};
use hololive_shared::postgres::{self, Pool, Querier, Row, Statement, Tx};

use super::observation::{self, Border, Rejected};

#[cfg(test)]
mod tests;

const LOCK_OFFSET: Statement = Statement::asset(include_str!("queries/lock_offset.sql"));
const NEXT: Statement = Statement::asset(include_str!("queries/next_observations.sql"));
const ADVANCE: Statement = Statement::asset(include_str!("queries/advance_offset.sql"));
const CATALOG: Statement = Statement::asset(include_str!("queries/catalog.sql"));
const CHAPTER: Statement = Statement::asset(include_str!("queries/chapter.sql"));
const BLOCK_BINDING: Statement = Statement::asset(include_str!("queries/block_binding.sql"));
const BLOCK_MISSING: Statement = Statement::asset(include_str!("queries/block_missing.sql"));
const BLOCK_REASSIGNED: Statement = Statement::asset(include_str!("queries/block_reassigned.sql"));
const INVALIDATE_FINAL: Statement = Statement::asset(include_str!("queries/invalidate_final.sql"));
const LOCK_CHAPTER: Statement = Statement::asset(include_str!("queries/lock_chapter.sql"));
const SNAPSHOT_STATE: Statement = Statement::asset(include_str!("queries/snapshot_state.sql"));
const DELETE_PROVISIONAL: Statement =
    Statement::asset(include_str!("queries/delete_provisional.sql"));
const BORDER: Statement = Statement::asset(include_str!("queries/border.sql"));
const DEADLINE: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
pub struct Consumed {
    pub applied: usize,
    pub rejected: usize,
    pub stopped: Option<Stop>,
}

#[derive(Debug)]
pub enum Stop {
    Gap {
        expected: i64,
        found: i64,
    },
    Version {
        seq: i64,
        version: i16,
    },
    Tail {
        next: i64,
        published: i64,
    },
    Apply {
        seq: i64,
        error: ApplyError,
        discard: Option<postgres::Error>,
    },
}

impl fmt::Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gap { expected, found } => write!(
                f,
                "event grade observation {expected} is missing before {found}"
            ),
            Self::Version { seq, version } => write!(
                f,
                "event grade observation {seq} has unsupported schema version {version}"
            ),
            Self::Tail { next, published } => write!(
                f,
                "event grade observation {next} is missing before published {published}"
            ),
            Self::Apply {
                seq,
                error,
                discard: None,
            } => write!(f, "apply event grade observation {seq}: {error}"),
            Self::Apply {
                seq,
                error,
                discard: Some(discard),
            } => write!(
                f,
                "apply event grade observation {seq}: {error}; discard failed: {discard}"
            ),
        }
    }
}

#[derive(Debug)]
pub enum ConsumeError {
    Db(postgres::Error),
    OffsetMoved,
}

impl fmt::Display for ConsumeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Db(error) => write!(f, "consume event grade observations: {error}"),
            Self::OffsetMoved => f.write_str("event grade consumer offset moved concurrently"),
        }
    }
}

impl std::error::Error for ConsumeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Db(error) => Some(error),
            Self::OffsetMoved => None,
        }
    }
}

impl From<postgres::Error> for ConsumeError {
    fn from(error: postgres::Error) -> Self {
        Self::Db(error)
    }
}

struct Observation {
    seq: i64,
    version: i16,
    kind: String,
    started: SystemTime,
    observed: SystemTime,
    payload: String,
}

impl Observation {
    fn read(row: &Row) -> Result<Self, postgres::Error> {
        Ok(Self {
            seq: row.try_get(0).map_err(postgres::Error::Db)?,
            version: row.try_get(1).map_err(postgres::Error::Db)?,
            kind: row.try_get(2).map_err(postgres::Error::Db)?,
            started: row.try_get(3).map_err(postgres::Error::Db)?,
            observed: row.try_get(4).map_err(postgres::Error::Db)?,
            payload: row.try_get(5).map_err(postgres::Error::Db)?,
        })
    }
}

#[derive(Debug)]
pub enum ApplyError {
    Rejected(Rejected),
    Malformed(&'static str, serde_json::Error),
    Db(postgres::Error),
}

impl ApplyError {
    fn rejects(&self) -> bool {
        match self {
            Self::Rejected(_) | Self::Malformed(..) => true,
            Self::Db(error) => error
                .code()
                .is_some_and(|state| matches!(state.code().get(..2), Some("22" | "23"))),
        }
    }
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(rejected) => fmt::Display::fmt(rejected, f),
            Self::Malformed(kind, error) => write!(f, "decode {kind}: {error}"),
            Self::Db(error) => fmt::Display::fmt(error, f),
        }
    }
}

impl From<Rejected> for ApplyError {
    fn from(rejected: Rejected) -> Self {
        Self::Rejected(rejected)
    }
}

impl From<postgres::Error> for ApplyError {
    fn from(error: postgres::Error) -> Self {
        Self::Db(error)
    }
}

pub async fn consume(
    pool: &Pool,
    region: GradeRegion,
    limit: usize,
) -> Result<Consumed, ConsumeError> {
    let mut lease = pool.acquire_until(Instant::now() + DEADLINE).await?;
    let tx = lease.transaction().await?;
    let code = region.code();
    let offset = tx.query_one(&LOCK_OFFSET, &[&code]).await?;
    let applied: i64 = offset.try_get(0).map_err(postgres::Error::Db)?;
    let published: i64 = offset.try_get(1).map_err(postgres::Error::Db)?;
    let batch = i64::try_from(limit).unwrap_or(i64::MAX);
    let rows = tx.query(&NEXT, &[&code, &applied, &batch]).await?;
    let (mut consumed, last) = apply_batch(&tx, region, applied, &rows).await?;
    let drained = rows.len() < limit;
    if consumed.stopped.is_none() && drained && last < published {
        consumed.stopped = Some(Stop::Tail {
            next: last + 1,
            published,
        });
    }
    advance(tx, code, applied, last).await?;
    Ok(consumed)
}

async fn advance(tx: Tx<'_>, region: &str, applied: i64, last: i64) -> Result<(), ConsumeError> {
    if last == applied {
        tx.rollback().await?;
        return Ok(());
    }
    if tx.execute(&ADVANCE, &[&region, &applied, &last]).await? != 1 {
        return Err(ConsumeError::OffsetMoved);
    }
    tx.commit().await?;
    Ok(())
}

async fn apply_batch(
    tx: &Tx<'_>,
    region: GradeRegion,
    applied: i64,
    rows: &[Row],
) -> Result<(Consumed, i64), postgres::Error> {
    let mut consumed = Consumed::default();
    let mut last = applied;
    for row in rows {
        let observation = Observation::read(row)?;
        match apply_next(tx, region, last + 1, &observation).await {
            Ok(true) => consumed.applied += 1,
            Ok(false) => consumed.rejected += 1,
            Err(stop) => {
                consumed.stopped = Some(stop);
                break;
            }
        }
        last += 1;
    }
    Ok((consumed, last))
}

async fn apply_next(
    tx: &Tx<'_>,
    region: GradeRegion,
    seq: i64,
    observation: &Observation,
) -> Result<bool, Stop> {
    if observation.seq != seq {
        return Err(Stop::Gap {
            expected: seq,
            found: observation.seq,
        });
    }
    if observation.version != contract::SCHEMA_VERSION {
        return Err(Stop::Version {
            seq,
            version: observation.version,
        });
    }
    let stop = |error| Stop::Apply {
        seq,
        error: ApplyError::Db(error),
        discard: None,
    };
    tx.batch_execute("SAVEPOINT observation")
        .await
        .map_err(stop)?;
    let error = match apply(tx, region, observation).await {
        Ok(()) => {
            tx.batch_execute("RELEASE SAVEPOINT observation")
                .await
                .map_err(stop)?;
            return Ok(true);
        }
        Err(error) => error,
    };
    let discarded = tx
        .batch_execute("ROLLBACK TO SAVEPOINT observation; RELEASE SAVEPOINT observation")
        .await;
    settle_fault(seq, error, discarded.err())
}

fn settle_fault(
    seq: i64,
    error: ApplyError,
    discard: Option<postgres::Error>,
) -> Result<bool, Stop> {
    if discard.is_none() && error.rejects() {
        tracing::warn!(seq, reason = %error, "event grade observation rejected");
        return Ok(false);
    }
    Err(Stop::Apply {
        seq,
        error,
        discard,
    })
}

async fn apply(
    tx: &Tx<'_>,
    region: GradeRegion,
    observation: &Observation,
) -> Result<(), ApplyError> {
    let payload = observation.payload.as_bytes();
    match observation.kind.as_str() {
        contract::KIND_CATALOG => {
            let body = CatalogObservation::decode(payload)
                .map_err(|error| ApplyError::Malformed(contract::KIND_CATALOG, error))?;
            observation::check_catalog(&body)?;
            store_catalog(tx, region.code(), observation.observed, &body).await
        }
        contract::KIND_CUTOFF => {
            let body = CutoffObservation::decode(payload)
                .map_err(|error| ApplyError::Malformed(contract::KIND_CUTOFF, error))?;
            let border = observation::border(body, observation.started, observation.observed)?;
            store_border(tx, region.code(), &border).await
        }
        _ => Err(Rejected("unknown observation kind").into()),
    }
}

async fn store_catalog(
    tx: &Tx<'_>,
    region: &str,
    observed: SystemTime,
    body: &CatalogObservation,
) -> Result<(), ApplyError> {
    if tx.execute(&CATALOG, &[&region, &observed]).await? != 1 {
        return Err(Rejected("out-of-order catalog observation").into());
    }
    let blocked = block(tx, region, body).await?;
    for chapter in &body.chapters {
        if !blocked.contains(&chapter.chapter_id) {
            store_chapter(tx, region, observed, chapter).await?;
        }
    }
    Ok(())
}

async fn block(
    tx: &Tx<'_>,
    region: &str,
    body: &CatalogObservation,
) -> Result<HashSet<String>, postgres::Error> {
    if body.quarantine_missing {
        let confirmed: Vec<&str> = body
            .bindings
            .iter()
            .map(|binding| binding.chapter_id.as_str())
            .collect();
        tx.execute(&BLOCK_MISSING, &[&region, &confirmed]).await?;
    }
    let blocked = reassigned(tx, region, &body.bindings).await?;
    if !body.conflicts.is_empty() {
        tx.execute(&BLOCK_BINDING, &[&region, &body.conflicts])
            .await?;
    }
    Ok(blocked)
}

async fn reassigned(
    tx: &Tx<'_>,
    region: &str,
    bindings: &[Binding],
) -> Result<HashSet<String>, postgres::Error> {
    let (events, chapters): (Vec<&str>, Vec<&str>) = bindings
        .iter()
        .map(|binding| (binding.event_id.as_str(), binding.chapter_id.as_str()))
        .unzip();
    tx.query(&BLOCK_REASSIGNED, &[&region, &events, &chapters])
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(postgres::Error::Db))
        .collect()
}

async fn store_chapter(
    tx: &Tx<'_>,
    region: &str,
    observed: SystemTime,
    chapter: &Chapter,
) -> Result<(), postgres::Error> {
    let at = |timestamp: hololive_shared::rfc3339::Timestamp| SystemTime::from(timestamp.get());
    let (starts, ends) = (at(chapter.starts_at), at(chapter.ends_at));
    let (event_ends, reveals) = (at(chapter.event_ends_at), at(chapter.reveals_at));
    let row = tx
        .query_one(
            &CHAPTER,
            &[
                &region,
                &chapter.event_id,
                &chapter.chapter_id,
                &chapter.event_type,
                &starts,
                &ends,
                &event_ends,
                &reveals,
                &observed,
            ],
        )
        .await?;
    let rescheduled: bool = row.try_get(0).map_err(postgres::Error::Db)?;
    if rescheduled {
        let final_after = event_ends.max(reveals);
        tx.execute(
            &INVALIDATE_FINAL,
            &[
                &region,
                &chapter.event_id,
                &chapter.chapter_id,
                &final_after,
            ],
        )
        .await?;
    }
    Ok(())
}

async fn store_border(tx: &Tx<'_>, region: &str, border: &Border) -> Result<(), ApplyError> {
    let (event, chapter) = (&border.event_id, &border.chapter_id);
    let window = [&border.started, &border.observed];
    let locked = tx
        .query_opt(
            &LOCK_CHAPTER,
            &[
                &region,
                event,
                chapter,
                window[0],
                window[1],
                &border.is_final,
            ],
        )
        .await?;
    if locked.is_none() {
        return Err(Rejected("border observation outside chapter window").into());
    }
    if snapshot_kept(tx, region, border).await? {
        return Ok(());
    }
    tx.execute(
        &BORDER,
        &[
            &region,
            event,
            chapter,
            window[0],
            window[1],
            &border.is_final,
            &border.ranks,
            &border.scores,
        ],
    )
    .await?;
    Ok(())
}

async fn snapshot_kept(tx: &Tx<'_>, region: &str, border: &Border) -> Result<bool, ApplyError> {
    let (event, chapter) = (&border.event_id, &border.chapter_id);
    let state = tx
        .query_one(
            &SNAPSHOT_STATE,
            &[
                &region,
                event,
                chapter,
                &border.is_final,
                &border.observed,
                &border.ranks,
                &border.scores,
            ],
        )
        .await?;
    let exists: bool = state.try_get(0).map_err(postgres::Error::Db)?;
    let accepted: bool = state.try_get(1).map_err(postgres::Error::Db)?;
    match (exists, accepted, border.is_final) {
        (false, ..) => Ok(false),
        (true, false, _) => {
            Err(Rejected("border snapshot conflicts with stored observation").into())
        }
        (true, true, true) => Ok(true),
        (true, true, false) => {
            tx.execute(&DELETE_PROVISIONAL, &[&region, event, chapter])
                .await?;
            Ok(false)
        }
    }
}
