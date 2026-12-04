use std::fmt;

use hololive_shared::postgres::{Lease, Pool, Querier, Statement};

use crate::server;

const LOCK: Statement = Statement::asset(include_str!("queries/cluster_lock.sql"));

pub struct ClusterLock {
    _lease: Lease,
    _pool: Pool,
}

impl fmt::Debug for ClusterLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClusterLock").finish_non_exhaustive()
    }
}

pub async fn cluster_lock(name: &str) -> ClusterLock {
    let pool = server::admin()
        .await
        .unwrap_or_else(|error| panic!("dbtest: connect for cluster lock {name}: {error}"));
    let mut lease = pool
        .acquire()
        .await
        .unwrap_or_else(|error| panic!("dbtest: acquire cluster lock {name}: {error}"));
    lease.set_retire_on_release(true);
    lease
        .query_one(&LOCK, &[&name])
        .await
        .unwrap_or_else(|error| panic!("dbtest: take cluster lock {name}: {error}"));
    ClusterLock {
        _lease: lease,
        _pool: pool,
    }
}
