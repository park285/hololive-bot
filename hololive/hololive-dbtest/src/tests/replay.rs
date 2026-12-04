use hololive_shared::postgres::{Querier, Statement};

use crate::TestDatabase;

const DATABASE_DEFAULT: Statement = Statement::asset(
    "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_db_role_setting AS database_setting CROSS JOIN LATERAL pg_catalog.unnest(database_setting.setconfig) AS setting(config) WHERE database_setting.setdatabase = (SELECT database_catalog.oid FROM pg_catalog.pg_database AS database_catalog WHERE database_catalog.datname = pg_catalog.current_database()) AND database_setting.setrole = 0 AND setting.config LIKE 'idle_in_transaction_session_timeout=%')",
);
const SESSION_SETTING: Statement = Statement::asset(
    "SELECT setting::bigint, unit FROM pg_catalog.pg_settings WHERE name = 'idle_in_transaction_session_timeout'",
);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replayed_databases_default_idle_transactions_to_five_minutes() {
    let database = TestDatabase::replay().await;
    let lease = database.pool().acquire().await.expect("lease");
    let configured: bool = lease
        .query_one(&DATABASE_DEFAULT, &[])
        .await
        .expect("database default")
        .get(0);
    assert!(
        configured,
        "idle_in_transaction_session_timeout database default is missing"
    );
    let fresh = database.open_pool().await;
    let session = fresh.acquire().await.expect("fresh session");
    let row = session
        .query_one(&SESSION_SETTING, &[])
        .await
        .expect("setting");
    assert_eq!(
        (row.get::<_, i64>(0), row.get::<_, &str>(1)),
        (300_000, "ms")
    );
}
