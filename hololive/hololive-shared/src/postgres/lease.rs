use std::fmt;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use deadpool::managed::Object;
use deadpool_postgres::{ClientWrapper, Transaction};
use tokio::sync::OwnedSemaphorePermit;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::ToSql;
use tokio_postgres::{CancelToken, IsolationLevel, Row};
use tokio_util::task::TaskTracker;

use super::Error;
use super::options::CancelPolicy;
use super::pool::Connector;
use super::statement::Statement;
use super::transport::Transport;

const ROLLBACK_TIMEOUT: Duration = Duration::from_secs(5);
const DISCARD_CANCEL_TIMEOUT: Duration = Duration::from_secs(5);
const STALE_PLAN: &str = "cached plan must not change result type";

pub(super) struct Control {
    tainted: AtomicBool,
    deadline: Option<Instant>,
    cancel: Option<CancelPolicy>,
    transport: Transport,
    token: CancelToken,
    discards: TaskTracker,
}

impl Control {
    pub(super) const fn new(
        cancel: Option<CancelPolicy>,
        transport: Transport,
        token: CancelToken,
        discards: TaskTracker,
    ) -> Self {
        Self {
            tainted: AtomicBool::new(false),
            deadline: None,
            cancel,
            transport,
            token,
            discards,
        }
    }

    async fn run<T>(
        &self,
        operation: impl Future<Output = Result<T, tokio_postgres::Error>>,
        deadline: Option<Instant>,
    ) -> Result<T, Error> {
        if self.tainted.load(Ordering::Acquire) {
            return Err(Error::Discarded);
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(Error::DeadlineExceeded);
        }
        let armed = Armed {
            tainted: &self.tainted,
            armed: true,
        };
        let result = match deadline {
            None => operation.await.map_err(Error::Db),
            Some(deadline) => self.bounded(operation, deadline).await,
        };
        armed.disarm();
        result
    }

    async fn bounded<T>(
        &self,
        operation: impl Future<Output = Result<T, tokio_postgres::Error>>,
        deadline: Instant,
    ) -> Result<T, Error> {
        let mut operation = pin!(operation);
        if let Ok(result) = tokio::time::timeout_at(deadline.into(), operation.as_mut()).await {
            return result.map_err(Error::Db);
        }
        let Some(policy) = self.cancel else {
            return Err(self.abandon());
        };
        let grace = (deadline + policy.deadline_delay).into();
        let delayed = (deadline + policy.cancel_delay).into();
        if let Ok(result) = tokio::time::timeout_at(delayed, operation.as_mut()).await {
            return result.map_err(Error::Db);
        }
        tokio::time::timeout_at(grace, self.transport.cancel(&self.token))
            .await
            .ok();
        match tokio::time::timeout_at(grace, operation).await {
            Ok(Err(error)) if error.code() == Some(&SqlState::QUERY_CANCELED) => {
                Err(Error::Db(error))
            }
            Ok(result) => {
                self.tainted.store(true, Ordering::Release);
                result.map_err(Error::Db)
            }
            Err(_) => Err(self.abandon()),
        }
    }

    fn abandon(&self) -> Error {
        self.tainted.store(true, Ordering::Release);
        Error::DeadlineExceeded
    }
}

struct Armed<'a> {
    tainted: &'a AtomicBool,
    armed: bool,
}

impl Armed<'_> {
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for Armed<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.tainted.store(true, Ordering::Release);
        }
    }
}

pub struct Lease {
    object: Option<Object<Connector>>,
    control: Control,
    retire: bool,
    retirement_pins: usize,
    permit: Option<OwnedSemaphorePermit>,
}

impl fmt::Debug for Lease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Lease")
            .field("deadline", &self.control.deadline)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TxOptions {
    pub isolation: Option<IsolationLevel>,
    pub read_only: bool,
    pub deferrable: bool,
}

impl Lease {
    pub(super) const fn new(
        object: Object<Connector>,
        permit: Option<OwnedSemaphorePermit>,
        control: Control,
    ) -> Self {
        Self {
            object: Some(object),
            control,
            retire: false,
            retirement_pins: 0,
            permit,
        }
    }

    pub const fn set_deadline(&mut self, deadline: Instant) {
        self.control.deadline = Some(deadline);
    }

    pub const fn clear_deadline(&mut self) {
        self.control.deadline = None;
    }

    pub const fn deadline(&self) -> Option<Instant> {
        self.control.deadline
    }

    pub const fn retire_on_release(&mut self) {
        self.retire = true;
    }

    pub const fn retires_on_release(&self) -> bool {
        self.retire || self.retirement_pins > 0
    }

    pub(crate) const fn pin_retirement(&mut self) {
        self.retirement_pins += 1;
    }

    pub(crate) const fn unpin_retirement(&mut self) {
        self.retirement_pins = self.retirement_pins.saturating_sub(1);
    }

    pub fn discard(self) {
        self.control.tainted.store(true, Ordering::Release);
    }

    pub async fn ping(&self) -> Result<(), Error> {
        let client = self.client();
        self.control
            .run(
                async { client.simple_query("").await.map(drop) },
                self.control.deadline,
            )
            .await
    }

    pub async fn transaction(&mut self) -> Result<Tx<'_>, Error> {
        self.transaction_with(TxOptions::default()).await
    }

    pub async fn transaction_with(&mut self, options: TxOptions) -> Result<Tx<'_>, Error> {
        let Self {
            object, control, ..
        } = self;
        let client = &mut object
            .as_mut()
            .expect("a lease holds its connection until dropped")
            .client;
        let mut builder = client
            .build_transaction()
            .read_only(options.read_only)
            .deferrable(options.deferrable);
        if let Some(level) = options.isolation {
            builder = builder.isolation_level(level);
        }
        let txn = control.run(builder.start(), control.deadline).await?;
        Ok(Tx { txn, control })
    }

    fn client(&self) -> &ClientWrapper {
        &self
            .object
            .as_ref()
            .expect("a lease holds its connection until dropped")
            .client
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(mut object) = self.object.take() else {
            return;
        };
        let tainted = *self.control.tainted.get_mut();
        if !tainted && !self.retires_on_release() {
            object.released_at = Instant::now();
            return;
        }
        let runtime = match tokio::runtime::Handle::try_current() {
            Ok(runtime) if tainted => runtime,
            _ => {
                drop(Object::take(object));
                return;
            }
        };
        let transport = self.control.transport.clone();
        let token = self.control.token.clone();
        let permit = self.permit.take();
        runtime.spawn(self.control.discards.track_future(async move {
            tokio::time::timeout(DISCARD_CANCEL_TIMEOUT, transport.cancel(&token))
                .await
                .ok();
            drop(Object::take(object));
            drop(permit);
        }));
    }
}

pub struct Tx<'a> {
    txn: Transaction<'a>,
    control: &'a Control,
}

impl fmt::Debug for Tx<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tx").finish_non_exhaustive()
    }
}

impl Tx<'_> {
    pub async fn commit(self) -> Result<(), Error> {
        self.control
            .run(self.txn.commit(), self.control.deadline)
            .await
    }

    pub async fn rollback(self) -> Result<(), Error> {
        let result = self
            .control
            .run(self.txn.rollback(), Some(Instant::now() + ROLLBACK_TIMEOUT))
            .await;
        if result.is_err() {
            self.control.tainted.store(true, Ordering::Release);
        }
        result
    }
}

enum Session<'a> {
    Client(&'a ClientWrapper),
    Tx(&'a Transaction<'a>),
}

pub struct Target<'a> {
    session: Session<'a>,
    control: &'a Control,
}

pub trait Querier: Sync {
    fn target(&self) -> Target<'_>;

    fn execute(
        &self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
    ) -> impl Future<Output = Result<u64, Error>> + Send {
        async move { self.target().execute(statement, params).await }
    }

    fn query(
        &self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
    ) -> impl Future<Output = Result<Vec<Row>, Error>> + Send {
        async move { self.target().query(statement, params).await }
    }

    fn query_one(
        &self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
    ) -> impl Future<Output = Result<Row, Error>> + Send {
        async move { self.target().query_one(statement, params).await }
    }

    fn query_opt(
        &self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
    ) -> impl Future<Output = Result<Option<Row>, Error>> + Send {
        async move { self.target().query_opt(statement, params).await }
    }

    fn batch_execute(&self, sql: &str) -> impl Future<Output = Result<(), Error>> + Send {
        async move { self.target().batch_execute(sql).await }
    }

    fn query_one_unprepared(&self, sql: &str) -> impl Future<Output = Result<Row, Error>> + Send {
        async move { self.target().query_one_unprepared(sql).await }
    }
}

impl Querier for Lease {
    fn target(&self) -> Target<'_> {
        Target {
            session: Session::Client(self.client()),
            control: &self.control,
        }
    }
}

impl Querier for Tx<'_> {
    fn target(&self) -> Target<'_> {
        Target {
            session: Session::Tx(&self.txn),
            control: self.control,
        }
    }
}

impl Target<'_> {
    async fn prepare(
        &self,
        statement: &Statement,
    ) -> Result<tokio_postgres::Statement, tokio_postgres::Error> {
        match self.session {
            Session::Client(client) => client.prepare_cached(statement.sql()).await,
            Session::Tx(txn) => txn.prepare_cached(statement.sql()).await,
        }
    }

    async fn execute(
        &self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<u64, Error> {
        let operation = async {
            let prepared = self.prepare(statement).await?;
            match self.session {
                Session::Client(client) => client.execute(&prepared, params).await,
                Session::Tx(txn) => txn.execute(&prepared, params).await,
            }
        };
        self.finish(statement, operation).await
    }

    async fn query(
        &self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Vec<Row>, Error> {
        let operation = async {
            let prepared = self.prepare(statement).await?;
            match self.session {
                Session::Client(client) => client.query(&prepared, params).await,
                Session::Tx(txn) => txn.query(&prepared, params).await,
            }
        };
        self.finish(statement, operation).await
    }

    async fn query_one(
        &self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Row, Error> {
        let operation = async {
            let prepared = self.prepare(statement).await?;
            match self.session {
                Session::Client(client) => client.query_one(&prepared, params).await,
                Session::Tx(txn) => txn.query_one(&prepared, params).await,
            }
        };
        self.finish(statement, operation).await
    }

    async fn query_opt(
        &self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Option<Row>, Error> {
        let operation = async {
            let prepared = self.prepare(statement).await?;
            match self.session {
                Session::Client(client) => client.query_opt(&prepared, params).await,
                Session::Tx(txn) => txn.query_opt(&prepared, params).await,
            }
        };
        self.finish(statement, operation).await
    }

    async fn batch_execute(&self, sql: &str) -> Result<(), Error> {
        let operation = async {
            match self.session {
                Session::Client(client) => client.batch_execute(sql).await,
                Session::Tx(txn) => txn.batch_execute(sql).await,
            }
        };
        self.control.run(operation, self.control.deadline).await
    }

    async fn query_one_unprepared(&self, sql: &str) -> Result<Row, Error> {
        let operation = async {
            match self.session {
                Session::Client(client) => client.query_typed_one(sql, &[]).await,
                Session::Tx(txn) => txn.query_typed_one(sql, &[]).await,
            }
        };
        self.control.run(operation, self.control.deadline).await
    }

    async fn finish<T>(
        &self,
        statement: &Statement,
        operation: impl Future<Output = Result<T, tokio_postgres::Error>>,
    ) -> Result<T, Error> {
        let result = self.control.run(operation, self.control.deadline).await;
        if let Err(error) = &result
            && stale_plan(error)
        {
            let cache = match self.session {
                Session::Client(client) => &client.statement_cache,
                Session::Tx(txn) => &txn.statement_cache,
            };
            cache.remove(statement.sql(), &[]);
        }
        result
    }
}

fn stale_plan(error: &Error) -> bool {
    let Error::Db(error) = error else {
        return false;
    };
    error.as_db_error().is_some_and(|db| {
        *db.code() == SqlState::INVALID_SQL_STATEMENT_NAME
            || (*db.code() == SqlState::FEATURE_NOT_SUPPORTED
                && db.message().starts_with(STALE_PLAN))
    })
}
