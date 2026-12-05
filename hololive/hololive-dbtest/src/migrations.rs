use std::path::{Path, PathBuf};
use std::{fmt, fs, io};

use hololive_shared::migration::{self, File, LoadError, load_dir, settle_constraints};
use hololive_shared::postgres::{self, Pool, Querier, Statement, Tx};

const MIGRATIONS_DIR_ENV: &str = "HOLOLIVE_MIGRATIONS_DIR";
const LEDGER_INSTALLED: Statement = Statement::asset(include_str!("queries/ledger_installed.sql"));
const DATABASE_OCCUPIED: Statement =
    Statement::asset(include_str!("queries/database_occupied.sql"));
const CREATE_LEDGER: Statement = Statement::asset(include_str!("queries/create_ledger.sql"));
const LEDGER_RECEIPTS: Statement = Statement::asset(include_str!("queries/ledger_receipts.sql"));
const RECORD_RECEIPT: Statement = Statement::asset(include_str!("queries/record_receipt.sql"));

#[derive(Debug)]
pub enum Error {
    Load(LoadError),
    Postgres {
        context: &'static str,
        source: postgres::Error,
    },
    Migration(migration::Error),
    Occupied,
    EmptyLedger,
    UnexpectedReceipt(String),
    TemplateBusy(String),
    Lock(String),
    Unlisted {
        path: PathBuf,
        source: io::Error,
    },
    Cleanup {
        error: Box<Self>,
        cleanup: Box<Self>,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(source) => write!(f, "read dbtest migrations: {source}"),
            Self::Postgres { context, source } => write!(f, "{context}: {source}"),
            Self::Migration(source) => source.fmt(f),
            Self::Occupied => f.write_str("dbtest baseline requires an empty database"),
            Self::EmptyLedger => f.write_str("empty dbtest ledger"),
            Self::UnexpectedReceipt(name) => write!(f, "unexpected dbtest receipt {name}"),
            Self::TemplateBusy(name) => {
                write!(f, "migration template {name} still has sessions")
            }
            Self::Lock(message) => f.write_str(message),
            Self::Unlisted { path, source } => {
                write!(f, "read unlisted migration {}: {source}", path.display())
            }
            Self::Cleanup { error, cleanup } => write!(f, "{error}; cleanup: {cleanup}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Load(source) => Some(source),
            Self::Postgres { source, .. } => Some(source),
            Self::Migration(source) => Some(source),
            Self::Unlisted { source, .. } => Some(source),
            Self::Cleanup { error, .. } => Some(error.as_ref()),
            _ => None,
        }
    }
}

pub fn db(context: &'static str) -> impl Fn(postgres::Error) -> Error {
    move |source| Error::Postgres { context, source }
}

pub fn migrations_dir() -> PathBuf {
    std::env::var(MIGRATIONS_DIR_ENV)
        .ok()
        .map(|dir| dir.trim().to_owned())
        .filter(|dir| !dir.is_empty())
        .map_or_else(
            || {
                PathBuf::from(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../hololive-api/scripts/migrations"
                ))
            },
            PathBuf::from,
        )
}

pub fn read_migrations(dir: &Path) -> Result<Vec<File>, Error> {
    load_dir(dir).map_err(Error::Load)
}

pub async fn apply_migrations(pool: &Pool) -> Result<(), Error> {
    apply_migrations_from(pool, &migrations_dir()).await
}

pub async fn apply_migrations_from(pool: &Pool, dir: &Path) -> Result<(), Error> {
    let files = read_migrations(dir)?;
    install(pool, &files).await
}

pub async fn install(pool: &Pool, files: &[File]) -> Result<(), Error> {
    let mut lease = pool
        .acquire()
        .await
        .map_err(db("acquire dbtest migration connection"))?;
    let tx = lease
        .transaction()
        .await
        .map_err(db("begin dbtest migrations"))?;
    let installed: bool = tx
        .query_one(&LEDGER_INSTALLED, &[])
        .await
        .map_err(db("inspect dbtest schema"))?
        .get(0);
    if installed {
        advance(&tx, files).await?;
    } else {
        bootstrap(&tx, files).await?;
    }
    tx.commit().await.map_err(db("commit dbtest migrations"))
}

async fn advance(tx: &Tx<'_>, files: &[File]) -> Result<(), Error> {
    let rows = tx
        .query(&LEDGER_RECEIPTS, &[])
        .await
        .map_err(db("read dbtest receipts"))?;
    for (index, row) in rows.iter().enumerate() {
        let name: &str = row.get(0);
        let checksum: &str = row.get(1);
        if !files
            .get(index)
            .is_some_and(|file| file.name == name && file.checksum == checksum)
        {
            return Err(Error::UnexpectedReceipt(name.to_owned()));
        }
    }
    let Some(last) = rows.len().checked_sub(1) else {
        return Err(Error::EmptyLedger);
    };
    files[last].verify(tx).await.map_err(Error::Migration)?;
    apply_pending(tx, &files[rows.len()..]).await
}

async fn bootstrap(tx: &Tx<'_>, files: &[File]) -> Result<(), Error> {
    let occupied: bool = tx
        .query_one(&DATABASE_OCCUPIED, &[])
        .await
        .map_err(db("inspect dbtest baseline target"))?
        .get(0);
    if occupied {
        return Err(Error::Occupied);
    }
    tx.batch_execute(CREATE_LEDGER.sql())
        .await
        .map_err(db("create dbtest ledger"))?;
    apply_pending(tx, files).await
}

async fn apply_pending(tx: &Tx<'_>, files: &[File]) -> Result<(), Error> {
    for file in files {
        file.apply(tx).await.map_err(Error::Migration)?;
        tx.execute(&RECORD_RECEIPT, &[&file.name, &file.checksum])
            .await
            .map_err(db("record dbtest migration"))?;
        settle_constraints(tx).await.map_err(Error::Migration)?;
        file.verify(tx).await.map_err(Error::Migration)?;
    }
    Ok(())
}

pub async fn apply_unlisted(pool: &Pool) -> Result<(), Error> {
    let lease = pool
        .acquire()
        .await
        .map_err(db("acquire unlisted migration connection"))?;
    for sql in unlisted_migrations(&migrations_dir())? {
        lease
            .batch_execute(&sql)
            .await
            .map_err(db("apply unlisted migration"))?;
    }
    Ok(())
}

fn unlisted_migrations(dir: &Path) -> Result<Vec<String>, Error> {
    let listed: Vec<String> = read_migrations(dir)?
        .into_iter()
        .map(|file| file.name)
        .collect();
    let unreadable = |source| Error::Unlisted {
        path: dir.to_owned(),
        source,
    };
    let mut names: Vec<String> = fs::read_dir(dir)
        .map_err(unreadable)?
        .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()
        .map_err(unreadable)?;
    names.retain(|name| {
        Path::new(name)
            .extension()
            .is_some_and(|extension| extension == "sql")
            && !listed.contains(name)
    });
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let path = dir.join(&name);
            fs::read_to_string(&path).map_err(|source| Error::Unlisted { path, source })
        })
        .collect()
}
