use envutil::Env;
use hololive_shared::database::{RuntimePool, open_maintenance, open_runtime};
use hololive_shared::postgres::{Endpoint, Querier, Statement};
use hololive_shared::secret::Secret;
use hololive_shared::settings::PostgresSettings;

use crate::TestDatabase;

const SESSION: Statement = Statement::asset(
    "SELECT current_setting('application_name'), current_setting('statement_timeout')",
);

fn settings(database: &TestDatabase) -> PostgresSettings {
    let config = database.config();
    let Endpoint::Tcp { host, port } = config.endpoint else {
        panic!("the test server listens on TCP");
    };
    PostgresSettings {
        host,
        port: i64::from(port),
        socket_path: String::new(),
        user: config.user,
        password: config.password.unwrap_or_else(|| Secret::new("")),
        database: config.database,
        ssl_mode: "disable".to_owned(),
        ssl_root_cert: String::new(),
        query_exec_mode: "cache_statement".to_owned(),
        pool_min_conns: 0,
        pool_max_conns: 2,
    }
}

async fn session(pool: &hololive_shared::postgres::Pool) -> (String, String) {
    let lease = pool.acquire().await.expect("lease");
    let row = lease.query_one(&SESSION, &[]).await.expect("session");
    (row.get(0), row.get(1))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_pools_name_themselves_and_bound_statements() {
    let database = TestDatabase::blank().await;
    let env = Env::from_pairs([("PGAPPNAME", "hololive-api")]);
    let pool = RuntimePool {
        name: "bot",
        reserved_conns: 1,
    };
    let runtime = open_runtime(&settings(&database), pool, &env)
        .await
        .expect("runtime pool");
    assert_eq!(
        session(&runtime).await,
        ("hololive-api/bot".to_owned(), "30s".to_owned())
    );
    runtime.close();
    let maintenance = open_maintenance(&settings(&database), &env)
        .await
        .expect("maintenance pool");
    assert_eq!(session(&maintenance).await, (String::new(), "0".to_owned()));
    maintenance.close();
}
