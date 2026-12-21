use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use envutil::Env;
use sqlitedb::rusqlite::{self, Connection, Params, Row, Transaction};
use sqlitedb::{Attached, Db, DbPath, Migration, Options, Owner, WriteError};
use time::OffsetDateTime;

mod commands;
mod error;
#[cfg(any(test, feature = "test-support"))]
pub mod fixture;
mod identity;
mod images;
mod inbox;
mod ledger;
mod nonce;
mod outbox;
mod sql;
#[cfg(test)]
mod tests;

pub use commands::{
    CommandExecutionRepository, CommandExecutionState, CommandExecutionStatus, CommandOutcome,
    WebhookClaim,
};
pub use error::{Error, Invalid, Operation, StorePathError};
pub use identity::{MESSAGE_IDENTITY_PREFIX, message_identity};
pub use images::{ImageDigest, ImageType, OfficialImageRepository, PublishedImage, StoredImage};
pub use inbox::{
    InboxClaim, InboxFailure, InboxMessage, InboxReclaim, InboxRelease, InboxReleaseOutcome,
    InboxRepository,
};
pub use ledger::{DurableLedgerMaintenance, DurableLedgerRepository};
pub use nonce::{WEBHOOK_NONCE_REPLAY_WINDOW, WebhookNonceStore};
pub(crate) use outbox::ManualReviewDelivery;
pub use outbox::{
    HandoffStatus, MANUAL_REPLAY_CUTOFF, ManualReviewOutcome, ManualReviewRow, OperatorDecision,
    ReplyAcceptance, ReplyClaimStep, ReplyHandoffClaim, ReplyHandoffSettlement, ReplyInsertOutcome,
    ReplyOutboxClaim, ReplyOutboxEntry, ReplyOutboxManualReviewStats, ReplyOutboxReclaim,
    ReplyOutboxRepository, ReplyOutboxSettlement, ReplyPolicy, SubmitStatus,
};
pub use sqlitedb::{Priority, WriteOptions};

use error::ReadError;
pub(crate) use error::TxError;

pub const STORE_PATH_ENV: &str = "BOT_DURABLE_STORE_PATH";

const READ_CONNECTIONS: usize = 4;
const CONNECTION_MAX_IDLE: Duration = Duration::from_secs(30);
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const JOURNAL_SIZE_LIMIT: i64 = 64 << 20;
const CHECKPOINT_INTERVAL: Duration = Duration::from_mins(5);
const MIGRATION_NAME: &str = "0001_bot_plane.sql";
const MIGRATION_SQL: &str = include_str!("durability/migrations/0001_bot_plane.sql");
const MEDIA_MIGRATION_SQL: &str = include_str!("durability/migrations/0002_reply_media.sql");
const IMAGES_MIGRATION_NAME: &str = "0001_kakao_official_images.sql";
const IMAGES_MIGRATION_SQL: &str =
    include_str!("durability/migrations/official_images/0001_kakao_official_images.sql");
const OFFICIAL_IMAGES_FILE: &str = "kakao-official-images.db";

type Clock = Arc<dyn Fn() -> OffsetDateTime + Send + Sync>;

const WRITER_STATEMENT_CACHE_CAPACITY: usize = 128;

pub(crate) struct Tx<'a>(&'a Transaction<'a>);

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadyQueueSnapshot {
    pub depth: u64,
    pub oldest_age: Duration,
}

#[derive(Clone, Debug)]
enum Handle {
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

pub const fn store_options() -> Options {
    Options {
        read_connections: READ_CONNECTIONS,
        connection_max_idle: CONNECTION_MAX_IDLE,
        busy_timeout: BUSY_TIMEOUT,
        journal_size_limit: JOURNAL_SIZE_LIMIT,
        checkpoint_interval: CHECKPOINT_INTERVAL,
    }
}

pub fn store_path(env: &Env) -> Result<PathBuf, StorePathError> {
    let path = match env.require(STORE_PATH_ENV) {
        Ok(path) => path.to_owned(),
        Err(envutil::Error::Missing { .. }) => String::new(),
        Err(error) => return Err(StorePathError::Env(error)),
    };
    if is_clean_absolute(Path::new(&path)) {
        Ok(PathBuf::from(path))
    } else {
        Err(StorePathError::NotCleanAbsolute(path))
    }
}

pub fn official_images_path(store_path: &Path) -> PathBuf {
    store_path.with_file_name(OFFICIAL_IMAGES_FILE)
}

fn is_clean_absolute(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
}

impl Store {
    pub async fn open(path: PathBuf) -> Result<Self, Error> {
        let store = Self::open_with(
            path,
            &[
                Migration::from_static(MIGRATION_NAME, MIGRATION_SQL),
                Migration::from_static("0002_reply_media.sql", MEDIA_MIGRATION_SQL),
                Migration::from_static(
                    "0003_release_reply_media.sql",
                    include_str!("durability/migrations/0003_release_reply_media.sql"),
                ),
                Migration::from_static(
                    "0004_legacy_media_fields.sql",
                    include_str!("durability/migrations/0004_legacy_media_fields.sql"),
                ),
            ],
        )
        .await?;
        if let Err(source) = store.write(|tx, _| outbox::media::migrate(tx)).await {
            if let Err(error) = store.close().await {
                tracing::warn!(%error, "durability: close store after a failed media migration");
            }
            return Err(Error::write(Operation::MigrateStore, None, source));
        }
        Ok(store)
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

    async fn open_with(path: PathBuf, migrations: &[Migration]) -> Result<Self, Error> {
        let db_path =
            DbPath::try_from(path).map_err(|source| Error::store(Operation::OpenStore, source))?;
        let db = Db::open(db_path, store_options())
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
        let db = Db::attach(db_path, store_options())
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

fn unix_millis(at: OffsetDateTime) -> i64 {
    i64::try_from(at.unix_timestamp_nanos().div_euclid(1_000_000)).unwrap_or(i64::MAX)
}

fn timestamp(column: usize, ms: i64) -> Result<OffsetDateTime, rusqlite::Error> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Integer,
            Box::new(error),
        )
    })
}

fn millis_duration(ms: i64) -> Duration {
    Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

fn count(affected: usize) -> u64 {
    u64::try_from(affected).unwrap_or(u64::MAX)
}
