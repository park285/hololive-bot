use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use sqlitedb::rusqlite::{self, Connection, Params, Row, Transaction};
use sqlitedb::{
    Attached, Db, DbPath, Migration, Options, Owner, Priority, WriteError, WriteOptions,
};
use time::OffsetDateTime;

use super::convert::unix_millis;
use super::error::{Error, Operation, ReadError, TxError};
use super::sql;

pub(super) const MIGRATION_NAME: &str = "0001_bot_plane.sql";

pub(super) const MIGRATION_SQL: &str = include_str!("migrations/0001_bot_plane.sql");

pub(super) const MEDIA_MIGRATION_SQL: &str = include_str!("migrations/0002_reply_media.sql");

pub(super) const IMAGES_MIGRATION_NAME: &str = "0001_kakao_official_images.sql";

pub(super) const IMAGES_MIGRATION_SQL: &str =
    include_str!("migrations/official_images/0001_kakao_official_images.sql");

pub(super) type Clock = Arc<dyn Fn() -> OffsetDateTime + Send + Sync>;

pub(super) const WRITER_STATEMENT_CACHE_CAPACITY: usize = 128;

pub struct Tx<'a>(&'a Transaction<'a>);

impl Tx<'_> {
    pub(crate) fn execute<P: Params>(&self, sql: &str, params: P) -> rusqlite::Result<usize> {
        self.0.prepare_cached(sql)?.execute(params)
    }

    pub(crate) fn query_row<T, P, F>(&self, sql: &str, params: P, f: F) -> rusqlite::Result<T>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    {
        self.0.prepare_cached(sql)?.query_row(params, f)
    }
}

impl<'a> std::ops::Deref for Tx<'a> {
    type Target = Transaction<'a>;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

#[derive(Clone, Debug)]
pub(super) enum Handle {
    Owner(Arc<Db<Owner>>),
    Attached(Arc<Db<Attached>>),
}

impl Handle {
    async fn write<T, E, F>(&self, options: WriteOptions, apply: F) -> Result<T, WriteError<E>>
    where
        F: FnOnce(&Transaction<'_>) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        match self {
            Self::Owner(db) => db.write(options, apply).await,
            Self::Attached(db) => db.write(options, apply).await,
        }
    }

    async fn read<T, E, F>(&self, read: F) -> Result<T, E>
    where
        F: FnOnce(&Connection) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<sqlitedb::Error> + Send + 'static,
    {
        match self {
            Self::Owner(db) => db.read(read).await,
            Self::Attached(db) => db.read(read).await,
        }
    }

    async fn close(&self) -> Result<(), sqlitedb::Error> {
        match self {
            Self::Owner(db) => db.close().await,
            Self::Attached(db) => db.close().await,
        }
    }
}

#[derive(Clone)]
pub struct Store {
    db: Handle,
    clock: Clock,
    write: WriteOptions,
}

impl fmt::Debug for Store {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Store")
            .field("db", &self.db)
            .field("write", &self.write)
            .finish_non_exhaustive()
    }
}

impl Store {
    pub async fn open(path: PathBuf) -> Result<Self, Error> {
        Self::open_with(
            path,
            &[
                Migration::from_static(MIGRATION_NAME, MIGRATION_SQL),
                Migration::from_static("0002_reply_media.sql", MEDIA_MIGRATION_SQL),
                Migration::from_static(
                    "0003_release_reply_media.sql",
                    include_str!("migrations/0003_release_reply_media.sql"),
                ),
                Migration::from_static(
                    "0004_legacy_media_fields.sql",
                    include_str!("migrations/0004_legacy_media_fields.sql"),
                ),
            ],
        )
        .await
    }

    pub async fn open_official_images(path: PathBuf) -> Result<Self, Error> {
        Self::open_with(
            path,
            &[Migration::from_static(
                IMAGES_MIGRATION_NAME,
                IMAGES_MIGRATION_SQL,
            )],
        )
        .await
    }

    pub(super) async fn open_with(path: PathBuf, migrations: &[Migration]) -> Result<Self, Error> {
        let db_path =
            DbPath::try_from(path).map_err(|source| Error::store(Operation::OpenStore, source))?;
        let db = Db::open(db_path, Options::default())
            .await
            .map_err(|source| Error::store(Operation::OpenStore, source))?;
        if let Err(source) = db.migrate(migrations).await {
            if let Err(error) = db.close().await {
                tracing::warn!(%error, "durability: close store after a failed migration");
            }
            return Err(Error::store(Operation::MigrateStore, source));
        }
        Ok(Self::new(Handle::Owner(Arc::new(db))))
    }

    pub async fn attach(path: PathBuf) -> Result<Self, Error> {
        let db_path = DbPath::try_from(path)
            .map_err(|source| Error::store(Operation::AttachStore, source))?;
        let db = Db::attach(db_path, Options::default())
            .await
            .map_err(|source| Error::store(Operation::AttachStore, source))?;
        Ok(Self::new(Handle::Attached(Arc::new(db))))
    }

    fn new(db: Handle) -> Self {
        Self {
            db,
            clock: Arc::new(OffsetDateTime::now_utc),
            write: WriteOptions::default(),
        }
    }

    pub async fn close(&self) -> Result<(), Error> {
        self.db
            .close()
            .await
            .map_err(|source| Error::store(Operation::CloseStore, source))
    }

    pub async fn ping(&self) -> Result<(), Error> {
        self.db
            .read(|connection| {
                connection
                    .query_row(sql::PING, [], |row| row.get::<_, i64>(0))
                    .map_err(ReadError::from)
            })
            .await
            .map(drop)
            .map_err(|source| Error::read(Operation::PingStore, None, source))
    }

    #[must_use]
    pub fn with_clock(&self, clock: impl Fn() -> OffsetDateTime + Send + Sync + 'static) -> Self {
        Self {
            clock: Arc::new(clock),
            ..self.clone()
        }
    }

    #[must_use]
    pub fn with_write(&self, write: WriteOptions) -> Self {
        Self {
            write,
            ..self.clone()
        }
    }

    #[must_use]
    pub fn within(&self, budget: Duration) -> Self {
        self.with_write(WriteOptions {
            priority: Priority::High,
            deadline: Some(tokio::time::Instant::now() + budget),
        })
    }

    pub(crate) async fn write<T, F>(&self, apply: F) -> Result<T, WriteError<TxError>>
    where
        F: FnOnce(&Tx<'_>, i64) -> Result<T, TxError> + Send + 'static,
        T: Send + 'static,
    {
        let clock = Arc::clone(&self.clock);
        self.db
            .write(self.write, move |transaction| {
                transaction.set_prepared_statement_cache_capacity(WRITER_STATEMENT_CACHE_CAPACITY);
                apply(&Tx(transaction), unix_millis(clock()))
            })
            .await
    }

    pub(crate) async fn read<T, F>(&self, read: F) -> Result<T, ReadError>
    where
        F: FnOnce(&Connection, i64) -> Result<T, rusqlite::Error> + Send + 'static,
        T: Send + 'static,
    {
        let now = self.now_ms();
        self.db
            .read(move |connection| read(connection, now).map_err(ReadError::from))
            .await
    }

    pub(crate) fn now_ms(&self) -> i64 {
        unix_millis((self.clock)())
    }
}
