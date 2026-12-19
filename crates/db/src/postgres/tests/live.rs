use crate::postgres::fixture;
use crate::postgres::{IsolationLevel, Lease, Pool, Querier, SqlState, Statement, TxOptions};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pool_applies_runtime_params_and_reports_server_errors() {
    let pool = Pool::open(&fixture::server().config(), &fixture::options())
        .await
        .expect("open pool");
    let lease = pool.acquire().await.expect("lease");
    let row = lease
        .query_one(
            &Statement::asset(
                "SELECT current_setting('statement_timeout'), current_setting('application_name')",
            ),
            &[],
        )
        .await
        .expect("settings");
    assert_eq!(row.get::<_, String>(0), "30s");
    assert_eq!(row.get::<_, String>(1), "hololive-rusttest");
    let failure = lease
        .query_one(&Statement::asset("SELECT 1 / $1::int"), &[&0_i32])
        .await
        .expect_err("division by zero");
    assert_eq!(failure.code(), Some(&SqlState::DIVISION_BY_ZERO));
    let row = lease
        .query_one(&Statement::asset("SELECT 1 + $1::int"), &[&41_i32])
        .await
        .expect("reuse after error");
    assert_eq!(row.get::<_, i32>(0), 42);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transactions_commit_roll_back_and_roll_back_on_drop() {
    let pool = Pool::open(&fixture::server().config(), &fixture::options())
        .await
        .expect("open pool");
    let mut lease = pool.acquire().await.expect("lease");
    lease
        .execute(
            &Statement::asset("CREATE TEMP TABLE tx_probe (id int)"),
            &[],
        )
        .await
        .expect("temp table");
    let insert = Statement::asset("INSERT INTO tx_probe VALUES ($1)");
    let tx = lease.transaction().await.expect("begin");
    tx.execute(&insert, &[&1_i32])
        .await
        .expect("insert committed");
    tx.commit().await.expect("commit");
    let tx = lease.transaction().await.expect("begin");
    tx.execute(&insert, &[&2_i32])
        .await
        .expect("insert rolled back");
    tx.rollback().await.expect("rollback");
    {
        let tx = lease.transaction().await.expect("begin");
        tx.execute(&insert, &[&3_i32])
            .await
            .expect("insert dropped");
    }
    assert_read_only_snapshot(&mut lease).await;
}

async fn assert_read_only_snapshot(lease: &mut Lease) {
    let options = TxOptions {
        isolation: Some(IsolationLevel::RepeatableRead),
        read_only: true,
        deferrable: false,
    };
    let tx = lease
        .transaction_with(options)
        .await
        .expect("read-only begin");
    let rows = tx
        .query(
            &Statement::asset("SELECT id FROM tx_probe ORDER BY id"),
            &[],
        )
        .await
        .expect("read rows");
    let ids: Vec<i32> = rows.iter().map(|row| row.get(0)).collect();
    assert_eq!(ids, [1]);
    let denied = tx
        .execute(
            &Statement::asset("CREATE TABLE read_only_probe (id int)"),
            &[],
        )
        .await
        .expect_err("read-only transaction");
    assert_eq!(denied.code(), Some(&SqlState::READ_ONLY_SQL_TRANSACTION));
    tx.rollback().await.expect("rollback read-only");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_cached_plans_are_dropped_from_the_statement_cache() {
    let pool = Pool::open(&fixture::server().config(), &fixture::options())
        .await
        .expect("open pool");
    let lease = pool.acquire().await.expect("lease");
    lease
        .execute(
            &Statement::asset("CREATE TEMP TABLE plan_probe (a int)"),
            &[],
        )
        .await
        .expect("temp table");
    let select = Statement::asset("SELECT * FROM plan_probe");
    assert!(
        lease
            .query(&select, &[])
            .await
            .expect("first plan")
            .is_empty()
    );
    lease
        .execute(
            &Statement::asset("ALTER TABLE plan_probe ADD COLUMN b int"),
            &[],
        )
        .await
        .expect("alter");
    lease
        .execute(
            &Statement::asset("INSERT INTO plan_probe VALUES (1, 2)"),
            &[],
        )
        .await
        .expect("insert");
    let stale = lease.query(&select, &[]).await.expect_err("stale plan");
    assert_eq!(stale.code(), Some(&SqlState::FEATURE_NOT_SUPPORTED));
    let rows = lease.query(&select, &[]).await.expect("replanned");
    assert_eq!(rows[0].len(), 2);
}
