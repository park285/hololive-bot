use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use hololive_db::postgres::Pool;

#[derive(Default)]
pub struct Pools(Mutex<Vec<Pool>>);

impl Pools {
    pub(super) fn track(&self, pool: &Pool) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(pool.clone());
    }

    pub(super) async fn shutdown(&self, limit: Duration) {
        let pools = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        for pool in pools {
            pool.shutdown(limit).await;
        }
    }
}
