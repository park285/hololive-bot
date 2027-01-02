use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_db::postgres::{self, Lease, Pool, Tx, TxOptions};

use super::error::{Error, db};
use super::types::ChangeTarget;

pub(super) const STORE_DEADLINE: Duration = Duration::from_secs(10);

type OnChanged = Arc<dyn Fn(ChangeTarget) + Send + Sync>;

#[derive(Clone)]
pub struct Store {
    pool: Pool,
    deadline: Duration,
    on_changed: Option<OnChanged>,
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("pool", &self.pool)
            .field("deadline", &self.deadline)
            .finish_non_exhaustive()
    }
}

impl Store {
    pub const fn new(pool: Pool) -> Self {
        Self {
            pool,
            deadline: STORE_DEADLINE,
            on_changed: None,
        }
    }

    #[must_use]
    pub fn on_changed(mut self, notify: impl Fn(ChangeTarget) + Send + Sync + 'static) -> Self {
        self.on_changed = Some(Arc::new(notify));
        self
    }

    pub(super) fn notify(&self, target: ChangeTarget) {
        if let Some(notify) = &self.on_changed {
            notify(target);
        }
    }

    pub(super) async fn lease(&self) -> Result<Lease, Error> {
        self.pool
            .acquire_until(Instant::now() + self.deadline)
            .await
            .map_err(db("acquire schedule poster database connection"))
    }
}

pub(super) async fn begin(lease: &mut Lease, options: TxOptions) -> Result<Tx<'_>, Error> {
    lease
        .transaction_with(options)
        .await
        .map_err(db("begin schedule poster transaction"))
}

pub(super) async fn finish<T>(tx: Tx<'_>, result: Result<T, Error>) -> Result<T, Error> {
    match result {
        Ok(value) => {
            tx.commit()
                .await
                .map_err(db("commit schedule poster transaction"))?;
            Ok(value)
        }
        Err(error) => {
            if let Err(rollback) = tx.rollback().await {
                tracing::error!(error = %rollback, "schedule poster transaction rollback failed");
            }
            Err(error)
        }
    }
}

pub(super) const fn read_only() -> TxOptions {
    TxOptions {
        isolation: Some(postgres::IsolationLevel::RepeatableRead),
        read_only: true,
        deferrable: false,
    }
}
