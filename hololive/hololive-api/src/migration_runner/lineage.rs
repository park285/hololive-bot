use hololive_shared::migration::{File, LedgerTable, receipts, settle_constraints};
use hololive_shared::postgres::{FromSql, Querier, Row, Statement, Tx};

use super::{BoxError, Error, Mode, Outcome, Refusal};

const SEARCH_PATH: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/migration_search_path.sql"
));
const LEDGERS_PRESENT: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/migration_ledgers_present.sql"
));
const LINEAGE_HEAD: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/lineage_head.sql"
));
const WINDOW_STATE: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/migration_window_state.sql"
));
const WINDOW_MARKER: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/migration_window_marker.sql"
));
const WRITER_DRAIN: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/writer_drain_state.sql"
));
pub(super) const EMPTY_DATABASE: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/empty_database.sql"
));
const INITIALIZATION_ROLES: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/initialization_roles.sql"
));
const ENSURE_CHECKSUMS: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/ensure_migration_checksums.sql"
));
const LOCK_LEDGERS: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/lock_migration_ledgers.sql"
));
const LEDGER_SNAPSHOT: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/ledger_snapshot.sql"
));
const RECORD_CHECKSUM: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/record_migration_checksum.sql"
));
const RECORD_APPLICATION: Statement = Statement::asset(include_str!(
    "../../internal/migrationrunner/queries/record_migration_application.sql"
));
const LEDGER_TABLE: &str = "public.schema_migrations";
const EPOCH3_SKIPPED_HISTORY: usize = 31;

pub(super) struct Plan<'a> {
    pub(super) files: &'a [File],
    pub(super) mode: Mode,
}

struct Head {
    epoch: i32,
    applied: usize,
}

impl Plan<'_> {
    pub(super) async fn resolve(
        &self,
        tx: &Tx<'_>,
        before_initialize: impl AsyncFnOnce() -> Result<(), BoxError>,
    ) -> Result<Outcome, Error> {
        tx.execute(&SEARCH_PATH, &[])
            .await
            .map_err(Error::query("select migration namespace"))?;
        let present = tx
            .query_one(&LEDGERS_PRESENT, &[])
            .await
            .map_err(Error::query("inspect migration ledgers"))?;
        let (migrations, checksums) = (flag(&present, 0)?, flag(&present, 1)?);
        if migrations != checksums {
            return Err(Error::Refused(Refusal::IncompleteLedgerPair));
        }
        if migrations {
            self.advance(tx).await
        } else {
            self.bootstrap(tx, before_initialize).await
        }
    }

    async fn advance(&self, tx: &Tx<'_>) -> Result<Outcome, Error> {
        let head = self.verify_head(tx).await?;
        let pending = &self.files[1 + head.applied..];
        if let Some(first) = pending.first()
            && (self.mode.verify_only() || self.mode.initialize_only())
        {
            return Err(Error::Pending(first.name.clone()));
        }
        if self.mode.migration_window() && !pending.is_empty() && !open_window(tx).await? {
            return Err(Error::Refused(Refusal::WriterDrainRequired));
        }
        apply_files(tx, pending).await?;
        let history = if head.epoch == 3 {
            EPOCH3_SKIPPED_HISTORY
        } else {
            0
        };
        let skipped = 1 + head.applied + history;
        Ok(Outcome {
            applied: pending.len(),
            skipped,
            total: skipped + pending.len(),
        })
    }

    async fn verify_head(&self, tx: &Tx<'_>) -> Result<Head, Error> {
        let row = tx
            .query_one(&LINEAGE_HEAD, &[&receipts(self.files)])
            .await
            .map_err(Error::query(
                "inspect migration head and card schema (partial cutovers must stay held)",
            ))?;
        let epoch: i32 = column(&row, 0)?;
        let applied = usize::try_from(column::<i32>(&row, 1)?).ok();
        let head = applied
            .filter(|_| epoch != 0)
            .and_then(|applied| Some((applied, self.files.get(applied)?)));
        let Some((applied, last)) = head else {
            return Err(Error::Refused(Refusal::UnrecognizedHead));
        };
        last.verify(tx)
            .await
            .map_err(Error::migration("verify applied schema"))?;
        if self.mode.migration_window() {
            let state = tx
                .query_one(&WINDOW_STATE, &[])
                .await
                .map_err(Error::query("inspect protected migration endpoint"))?;
            if !flag(&state, 0)? {
                return Err(Error::Refused(Refusal::PrivateConnectionRequired));
            }
        }
        Ok(Head { epoch, applied })
    }

    async fn bootstrap(
        &self,
        tx: &Tx<'_>,
        before_initialize: impl AsyncFnOnce() -> Result<(), BoxError>,
    ) -> Result<Outcome, Error> {
        if self.mode.migration_window() || self.mode.verify_only() {
            return Err(Error::Refused(Refusal::LineageRequired));
        }
        if !probe(tx, &EMPTY_DATABASE, "inspect empty database").await? {
            return Err(Error::Refused(Refusal::UntrackedObjects));
        }
        before_initialize().await.map_err(Error::Prepare)?;
        if self.mode.initialize_only()
            && !probe(
                tx,
                &INITIALIZATION_ROLES,
                "inspect application initialization prerequisites",
            )
            .await?
        {
            return Err(Error::Refused(Refusal::InitializationPrerequisites));
        }
        LEDGER_TABLE
            .parse::<LedgerTable>()
            .expect("the migration ledger name is a valid qualified identifier")
            .ensure(tx)
            .await
            .map_err(Error::migration("create migration ledger"))?;
        tx.execute(&ENSURE_CHECKSUMS, &[])
            .await
            .map_err(Error::query("create checksum ledger"))?;
        apply_files(tx, self.files).await?;
        Ok(Outcome {
            applied: self.files.len(),
            skipped: 0,
            total: self.files.len(),
        })
    }
}

pub(super) async fn open_window(tx: &Tx<'_>) -> Result<bool, Error> {
    tx.execute(&WINDOW_MARKER, &[])
        .await
        .map_err(Error::query("publish migration window marker"))?;
    probe(tx, &WRITER_DRAIN, "inspect writer drain").await
}

async fn apply_files(tx: &Tx<'_>, files: &[File]) -> Result<(), Error> {
    if files.is_empty() {
        return Ok(());
    }
    tx.execute(&LOCK_LEDGERS, &[])
        .await
        .map_err(Error::query("protect migration ledgers"))?;
    for file in files {
        let before = receipt_state(tx, "", "").await?;
        apply_file(tx, file).await?;
        let after = receipt_state(tx, &file.name, &file.checksum).await?;
        if before.is_none() || before != after {
            return Err(Error::LedgerModified(file.name.clone()));
        }
    }
    Ok(())
}

async fn apply_file(tx: &Tx<'_>, file: &File) -> Result<(), Error> {
    file.apply(tx)
        .await
        .map_err(Error::migration("execute pending migration"))?;
    tx.execute(&RECORD_CHECKSUM, &[&file.name, &file.checksum])
        .await
        .map_err(Error::query(format!("record checksum for {}", file.name)))?;
    tx.execute(&RECORD_APPLICATION, &[&file.name])
        .await
        .map_err(Error::query(format!("record application of {}", file.name)))?;
    settle_constraints(tx)
        .await
        .map_err(Error::migration(format!(
            "settle deferred effects of {}",
            file.name
        )))?;
    file.verify(tx)
        .await
        .map_err(Error::migration("verify migrated schema"))
}

async fn receipt_state(
    tx: &Tx<'_>,
    except: &str,
    checksum: &str,
) -> Result<Option<Vec<u8>>, Error> {
    let row = tx
        .query_one(&LEDGER_SNAPSHOT, &[&except, &checksum])
        .await
        .map_err(Error::query(
            "inspect ledger definitions and preserved receipts",
        ))?;
    column(&row, 0)
}

async fn probe(tx: &Tx<'_>, statement: &Statement, action: &'static str) -> Result<bool, Error> {
    let row = tx
        .query_one(statement, &[])
        .await
        .map_err(Error::query(action))?;
    flag(&row, 0)
}

fn flag(row: &Row, index: usize) -> Result<bool, Error> {
    column(row, index)
}

fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, Error> {
    row.try_get(index).map_err(|source| Error::Decode {
        index,
        source: Box::new(source),
    })
}
