use crate::durability::convert::unix_millis;
use std::error::Error as StdError;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use sqlitedb::WriteError;
use sqlitedb::rusqlite::types::Value;
use sqlitedb::rusqlite::{self, Row, params_from_iter};
use tempfile::TempDir;
use time::OffsetDateTime;

use crate::durability::error::TxError;
use crate::durability::{
    InboxMessage, InboxRepository, ReplyOutboxClaim, ReplyOutboxEntry, ReplyOutboxRepository,
    ReplyPolicy, Store,
};

pub(super) const LEASE: Duration = Duration::from_secs(30);
pub(super) const ROOM: &str = "room-1";
pub(super) const TOKEN: &str = "token-a";
pub(super) const MESSAGE: &str = "message:m-1";
pub(super) const OPERATOR: &str = "operator@example.com";
pub(super) const MAX_ATTEMPTS: u32 = 5;

type RowMap<T> = fn(&Row<'_>) -> rusqlite::Result<T>;

pub(super) struct Param(Value);

impl From<&str> for Param {
    fn from(value: &str) -> Self {
        Self(Value::Text(value.to_owned()))
    }
}

impl From<String> for Param {
    fn from(value: String) -> Self {
        Self(Value::Text(value))
    }
}

impl From<i64> for Param {
    fn from(value: i64) -> Self {
        Self(Value::Integer(value))
    }
}

impl From<Vec<u8>> for Param {
    fn from(value: Vec<u8>) -> Self {
        Self(Value::Blob(value))
    }
}

pub(super) fn values(params: Vec<Param>) -> Vec<Value> {
    params.into_iter().map(|Param(value)| value).collect()
}

pub(super) struct Fixture {
    pub(super) store: Store,
    pub(super) path: PathBuf,
    _dir: TempDir,
}

pub(super) async fn open() -> Fixture {
    let dir = tempfile::tempdir().expect("create temporary directory");
    let path = dir.path().join("durable").join("bot-durable.db");
    let store = Store::open(path.clone())
        .await
        .expect("open durability store");
    Fixture {
        store,
        path,
        _dir: dir,
    }
}

impl Fixture {
    pub(super) async fn try_exec(
        &self,
        sql: &'static str,
        args: Vec<Param>,
    ) -> Result<usize, WriteError<TxError>> {
        self.store
            .write(move |tx, _| {
                tx.execute(sql, params_from_iter(values(args)))
                    .map_err(TxError::from)
            })
            .await
    }

    pub(super) async fn exec(&self, sql: &'static str, args: Vec<Param>) -> usize {
        self.try_exec(sql, args)
            .await
            .expect("execute fixture statement")
    }

    pub(super) async fn try_row<T: Send + 'static>(
        &self,
        sql: &'static str,
        args: Vec<Param>,
        map: RowMap<T>,
    ) -> Result<Option<T>, WriteError<TxError>> {
        self.store
            .write(move |tx, _| {
                use sqlitedb::rusqlite::OptionalExtension as _;
                tx.query_row(sql, params_from_iter(values(args)), map)
                    .optional()
                    .map_err(TxError::from)
            })
            .await
    }

    pub(super) async fn row<T: Send + 'static>(
        &self,
        sql: &'static str,
        args: Vec<Param>,
        map: RowMap<T>,
    ) -> T {
        self.try_row(sql, args, map)
            .await
            .expect("query fixture row")
            .expect("fixture row exists")
    }

    pub(super) async fn int(&self, sql: &'static str, args: Vec<Param>) -> i64 {
        self.row(sql, args, |row| row.get(0)).await
    }

    pub(super) async fn text(&self, sql: &'static str, args: Vec<Param>) -> String {
        self.row(sql, args, |row| row.get(0)).await
    }

    pub(super) fn inbox(&self) -> InboxRepository {
        InboxRepository::new(self.store.clone())
    }

    pub(super) fn outbox(&self) -> ReplyOutboxRepository {
        outbox_with(&self.store)
    }
}

pub(super) fn outbox_with(store: &Store) -> ReplyOutboxRepository {
    ReplyOutboxRepository::new(store.clone(), policy())
}

pub(super) fn policy() -> ReplyPolicy {
    ReplyPolicy::new(
        nonzero(MAX_ATTEMPTS),
        iris_client::REPLY_AUTOMATIC_REPLAY_HORIZON,
    )
    .expect("valid reply policy")
}

pub(super) fn nonzero(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).expect("non-zero test value")
}

pub(super) fn now_ms() -> i64 {
    unix_millis(OffsetDateTime::now_utc())
}

pub(super) fn ago(duration: Duration) -> i64 {
    now_ms() - i64::try_from(duration.as_millis()).expect("test duration fits")
}

pub(super) fn message(message_id: &str, room_id: &str, ordering_key: &str) -> InboxMessage {
    InboxMessage {
        message_id: message_id.to_owned(),
        room_id: room_id.to_owned(),
        ordering_key: ordering_key.to_owned(),
        payload: r#"{"body":"x"}"#.to_owned(),
    }
}

pub(super) fn entry(message_id: &str, ordinal: u64, payload: &str) -> ReplyOutboxEntry {
    ReplyOutboxEntry {
        message_id: message_id.to_owned(),
        phase: "reply".to_owned(),
        ordinal,
        room_id: ROOM.to_owned(),
        payload: payload.to_owned(),
        images: Vec::new(),
        client_request_id: format!("hololive:v1:{message_id}:reply:{ordinal}"),
    }
}

pub(super) async fn admit_one(inbox: &InboxRepository, message: &InboxMessage) {
    assert_eq!(
        inbox.admit(message).await.expect("admit inbox message"),
        workercontract::AdmissionResult::Accepted
    );
}

pub(super) async fn claim_one(
    outbox: &ReplyOutboxRepository,
    entry: &ReplyOutboxEntry,
) -> ReplyOutboxClaim {
    assert_eq!(
        outbox.insert(entry).await.expect("insert reply"),
        crate::durability::ReplyInsertOutcome::Inserted
    );
    outbox
        .claim(TOKEN, LEASE)
        .await
        .expect("claim reply")
        .expect("a reply is claimable")
}

pub(super) struct ManualClock {
    millis: Arc<AtomicI64>,
    reads: Arc<AtomicI64>,
}

impl ManualClock {
    pub(super) fn starting_now() -> Self {
        Self {
            millis: Arc::new(AtomicI64::new(now_ms())),
            reads: Arc::new(AtomicI64::new(0)),
        }
    }

    pub(super) fn install(&self, store: &Store) -> Store {
        let millis = Arc::clone(&self.millis);
        let reads = Arc::clone(&self.reads);
        store.with_clock(move || {
            reads.fetch_add(1, Ordering::SeqCst);
            OffsetDateTime::from_unix_timestamp_nanos(
                i128::from(millis.load(Ordering::SeqCst)) * 1_000_000,
            )
            .expect("clock in range")
        })
    }

    pub(super) fn now(&self) -> i64 {
        self.millis.load(Ordering::SeqCst)
    }

    pub(super) fn set(&self, millis: i64) {
        self.millis.store(millis, Ordering::SeqCst);
    }

    pub(super) fn reads(&self) -> i64 {
        self.reads.load(Ordering::SeqCst)
    }
}

pub(super) async fn hold_writer(
    store: &Store,
) -> (std::sync::mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let (entered, wait_entered) = tokio::sync::oneshot::channel();
    let store = store.clone();
    let holder = tokio::spawn(async move {
        store
            .write(move |_, _| {
                let _entered = entered.send(());
                let _released = held.recv();
                Ok::<_, TxError>(())
            })
            .await
            .expect("holder write");
    });
    wait_entered.await.expect("holder entered the writer");
    (release, holder)
}

pub(super) fn sqlite_cause<'a>(error: &'a (dyn StdError + 'static)) -> Option<&'a rusqlite::Error> {
    let mut current = Some(error);
    while let Some(error) = current {
        if let Some(sqlite) = error.downcast_ref::<rusqlite::Error>() {
            return Some(sqlite);
        }
        current = error.source();
    }
    None
}

pub(super) fn assert_constraint(error: &(dyn StdError + 'static), message: &str) {
    let sqlite = sqlite_cause(error).expect("sqlite error in the chain");
    assert_eq!(
        sqlite.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ConstraintViolation),
        "{sqlite}"
    );
    assert!(sqlite.to_string().contains(message), "{sqlite}");
}

pub(super) fn json(value: &str) -> serde_json::Value {
    serde_json::from_str(value).expect("valid JSON")
}
