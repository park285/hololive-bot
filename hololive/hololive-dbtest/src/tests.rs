mod database;
mod guard;
mod lock;
mod rejection;
mod replay;
mod schema;
mod session;
mod template;

use hololive_shared::postgres::{Lease, Querier, Statement};

const BACKEND: Statement = Statement::asset("SELECT pg_backend_pid()");
const DATABASE_EXISTS: Statement =
    Statement::asset("SELECT EXISTS (SELECT FROM pg_database WHERE datname = $1)");

async fn backend(lease: &Lease) -> i32 {
    lease
        .query_one(&BACKEND, &[])
        .await
        .expect("backend pid")
        .get(0)
}

async fn database_exists(name: &str) -> bool {
    let admin = crate::server::admin().await.expect("admin pool");
    let lease = admin.acquire().await.expect("admin lease");
    lease
        .query_one(&DATABASE_EXISTS, &[&name])
        .await
        .expect("pg_database")
        .get(0)
}
