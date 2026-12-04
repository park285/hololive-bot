use hololive_dbtest::{TestDatabase, cluster_lock};
use std::time::{Duration, Instant};

use hololive_shared::postgres::{Lease, Pool, Querier, SqlState, Statement};

use super::env;
use crate::db_migrate::bootstrap::{LOGIN_ROLES, SCRAPER_GROUP, apply, credentials};

const WRITER_ROLES_LOCK: &str = "hololive-writer-roles";
const ADMISSION: &str =
    include_str!("../../../cmd/db-migrate/queries/bootstrap_writer_admission.sql");
const ROLE: Statement = Statement::asset(
    "SELECT rolcanlogin, rolconnlimit, COALESCE(rolpassword, '') FROM pg_catalog.pg_authid WHERE rolname = $1",
);
const MEMBER: Statement = Statement::asset("SELECT pg_has_role($1, 'hololive_scraper', 'MEMBER')");
const CONNECT: Statement =
    Statement::asset("SELECT has_database_privilege($1, current_database(), 'CONNECT')");
const SCHEMA_USAGE: Statement =
    Statement::asset("SELECT has_schema_privilege($1, 'public', 'USAGE')");
const PRIVATE: Statement = Statement::asset(
    "SELECT NOT has_function_privilege('public', 'hololive_writer_admission.reject_during_writer_drain()', 'EXECUTE')
     AND NOT has_schema_privilege('public', 'hololive_writer_admission', 'USAGE')",
);
const RENAME: Statement = Statement::asset("SELECT set_config('application_name', $1, false)");
const WRITER: &str = "hololive_collector_d";

fn fixture_env(runtime: &str) -> Vec<(&'static str, String)> {
    LOGIN_ROLES
        .iter()
        .map(|role| {
            let password = if role.user == "hololive_runtime" {
                runtime.to_owned()
            } else {
                format!("{}-fixture-phrase", role.user)
            };
            (role.env, password)
        })
        .collect()
}

async fn bootstrap(db: &TestDatabase, runtime: &str) {
    let vars = fixture_env(runtime);
    let pairs: Vec<(&str, &str)> = vars
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    let credentials = credentials(&env(&pairs), "admin-fixture-phrase").expect("credentials");
    apply(db.pool(), &credentials, db.name())
        .await
        .expect("bootstrap");
}

async fn role(pool: &Pool, user: &str) -> (bool, i32, String) {
    let row = pool
        .acquire()
        .await
        .expect("lease")
        .query_one(&ROLE, &[&user])
        .await
        .expect("role");
    (row.get(0), row.get(1), row.get(2))
}

async fn truth(pool: &Pool, statement: &Statement, user: &str) -> bool {
    pool.acquire()
        .await
        .expect("lease")
        .query_one(statement, &[&user])
        .await
        .expect("probe")
        .get(0)
}

async fn verifiers(pool: &Pool) -> Vec<String> {
    let mut found = Vec::new();
    for login in LOGIN_ROLES {
        found.push(role(pool, login.user).await.2);
    }
    found
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bootstrap_configures_every_login_role_and_the_scraper_group() {
    let _cluster = cluster_lock(WRITER_ROLES_LOCK).await;
    let db = TestDatabase::blank().await;
    bootstrap(&db, "runtime-fixture-phrase").await;
    let pool = db.pool();
    for login in LOGIN_ROLES {
        let (can_login, limit, verifier) = role(pool, login.user).await;
        assert!(can_login, "{}", login.user);
        assert_eq!(i64::from(limit), login.connection_limit, "{}", login.user);
        assert!(
            verifier.starts_with("SCRAM-SHA-256$4096:"),
            "{}",
            login.user
        );
        let reach = if login.collector {
            truth(pool, &MEMBER, login.user).await
        } else {
            truth(pool, &CONNECT, login.user).await
        };
        assert!(reach, "{}", login.user);
    }
    let (group_login, group_limit, group_password) = role(pool, SCRAPER_GROUP).await;
    assert!(!group_login);
    assert_eq!(group_limit, 0);
    assert_eq!(group_password, "");
    assert!(truth(pool, &CONNECT, SCRAPER_GROUP).await);
    assert!(truth(pool, &SCHEMA_USAGE, SCRAPER_GROUP).await);
    let runtime = db
        .open_pool_as("hololive_runtime", "runtime-fixture-phrase")
        .await
        .expect("runtime login");
    runtime.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rerunning_keeps_matching_verifiers_and_rotates_changed_ones() {
    let _cluster = cluster_lock(WRITER_ROLES_LOCK).await;
    let db = TestDatabase::blank().await;
    bootstrap(&db, "runtime-fixture-phrase").await;
    let first = verifiers(db.pool()).await;
    bootstrap(&db, "runtime-fixture-phrase").await;
    assert_eq!(verifiers(db.pool()).await, first);
    bootstrap(&db, "rotated-runtime-phrase").await;
    let rotated = verifiers(db.pool()).await;
    let runtime = LOGIN_ROLES
        .iter()
        .position(|login| login.user == "hololive_runtime")
        .expect("runtime");
    for (index, (before, after)) in first.iter().zip(&rotated).enumerate() {
        assert_eq!(
            before == after,
            index != runtime,
            "{}",
            LOGIN_ROLES[index].user
        );
    }
}

async fn login_code(db: &TestDatabase, user: &str) -> Option<SqlState> {
    match db
        .open_pool_as(user, "writer-admission-fixture-password")
        .await
    {
        Ok(pool) => {
            pool.close();
            None
        }
        Err(error) => Some(error.code().cloned().expect("server rejection")),
    }
}

async fn admission_fixture(lease: &Lease) {
    for sql in [
        ADMISSION,
        ADMISSION,
        "DROP ROLE IF EXISTS writer_admission_other",
        "CREATE ROLE writer_admission_other LOGIN PASSWORD 'writer-admission-fixture-password'",
        "ALTER ROLE hololive_collector_d LOGIN PASSWORD 'writer-admission-fixture-password'",
    ] {
        lease.batch_execute(sql).await.expect(sql);
    }
}

async fn wait_until_open(db: &TestDatabase) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while login_code(db, WRITER).await.is_some() {
        assert!(
            Instant::now() < deadline,
            "writer stayed closed after the drain ended"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writer_admission_closes_application_logins_while_writers_drain() {
    let _cluster = cluster_lock(WRITER_ROLES_LOCK).await;
    let db = TestDatabase::blank().await;
    let lease = db.pool().acquire().await.expect("lease");
    admission_fixture(&lease).await;
    assert_eq!(login_code(&db, WRITER).await, None);
    let admin_pool = db.open_pool().await;
    let mut admin = admin_pool.acquire().await.expect("admin session");
    admin.retire_on_release();
    for (name, writer, other) in [
        (
            "hololive-writers-draining",
            Some(SqlState::CANNOT_CONNECT_NOW),
            None,
        ),
        (
            "hololive-writers-drained",
            Some(SqlState::CANNOT_CONNECT_NOW),
            None,
        ),
    ] {
        admin.query_one(&RENAME, &[&name]).await.expect("rename");
        assert_eq!(login_code(&db, WRITER).await, writer, "{name}");
        assert_eq!(
            login_code(&db, "writer_admission_other").await,
            other,
            "{name}"
        );
    }
    drop(admin);
    admin_pool.close();
    wait_until_open(&db).await;
    let private: bool = lease
        .query_one(&PRIVATE, &[])
        .await
        .expect("privacy")
        .get(0);
    assert!(private, "writer admission objects are reachable by PUBLIC");
    lease
        .batch_execute("DROP ROLE writer_admission_other")
        .await
        .expect("drop fixture role");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writer_admission_rejects_objects_it_does_not_own() {
    let _cluster = cluster_lock(WRITER_ROLES_LOCK).await;
    let cases = [
        "ALTER FUNCTION hololive_writer_admission.reject_during_writer_drain() OWNER TO writer_admission_owner",
        "ALTER SCHEMA hololive_writer_admission OWNER TO writer_admission_owner",
        "CREATE FUNCTION hololive_writer_admission.unexpected() RETURNS integer LANGUAGE sql AS 'SELECT 1'",
        "DROP EVENT TRIGGER hololive_writer_admission; CREATE EVENT TRIGGER hololive_writer_admission ON ddl_command_start EXECUTE FUNCTION hololive_writer_admission.reject_during_writer_drain()",
    ];
    for tamper in cases {
        let db = TestDatabase::blank().await;
        let mut lease = db.pool().acquire().await.expect("lease");
        lease.batch_execute(ADMISSION).await.expect("admission");
        let tx = lease.transaction().await.expect("transaction");
        tx.batch_execute("CREATE ROLE writer_admission_owner")
            .await
            .expect("owner role");
        tx.batch_execute(tamper).await.expect(tamper);
        let error = tx.batch_execute(ADMISSION).await.expect_err(tamper);
        assert_eq!(
            error.code(),
            Some(&SqlState::INSUFFICIENT_PRIVILEGE),
            "{tamper}"
        );
        tx.rollback().await.expect("rollback");
    }
}
