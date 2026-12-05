use hololive_shared::postgres::{Lease, Querier, Statement};

use crate::{TestDatabase, apply_migrations, migrations_dir, read_migrations};

const TABLE: Statement = Statement::asset("SELECT to_regclass($1)::text");
const COLUMN: Statement = Statement::asset(
    "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1 AND column_name = $2)",
);
const DATABASE: Statement = Statement::asset("SELECT current_database()");
const INSERT_SETTING: Statement =
    Statement::asset("INSERT INTO acl_settings (key, value) VALUES ('enabled', 'true')");
const COUNT_SETTINGS: Statement = Statement::asset("SELECT count(*) FROM acl_settings");
const RECEIPTS: Statement =
    Statement::asset("SELECT count(*) FROM hololive_dbtest_internal.schema_migrations");
const PRIVILEGES: Statement = Statement::asset(
    "SELECT has_table_privilege('hololive_runtime', 'kakao_rooms', 'INSERT, UPDATE, DELETE')
        AND has_sequence_privilege('hololive_runtime', 'members_id_seq', 'USAGE')
        AND NOT has_table_privilege('hololive_alarm_worker', 'kakao_room_delivery_pauses', 'DELETE')",
);
const ROLES: Statement = Statement::asset(
    "SELECT to_regrole('hololive_runtime') IS NOT NULL AND to_regrole('hololive_alarm_worker') IS NOT NULL AND to_regrole('hololive_scraper') IS NOT NULL",
);

async fn assert_tables(lease: &Lease) {
    let tables = [
        "acl_settings",
        "acl_rooms",
        "alarms",
        "members",
        "youtube_notification_outbox",
    ];
    for table in tables {
        let found: Option<String> = lease
            .query_one(&TABLE, &[&table])
            .await
            .expect("to_regclass")
            .get(0);
        assert!(found.is_some(), "table {table} missing after migrations");
    }
}

async fn assert_columns(lease: &Lease) {
    let columns = [
        (
            "members",
            [
                "id",
                "slug",
                "channel_id",
                "english_name",
                "aliases",
                "photo",
                "org",
                "sync_source",
                "twitch_user_id",
            ]
            .as_slice(),
        ),
        (
            "alarms",
            [
                "id",
                "room_id",
                "user_id",
                "channel_id",
                "created_at",
                "alarm_types",
            ]
            .as_slice(),
        ),
    ];
    for (table, names) in columns {
        for column in names {
            let exists: bool = lease
                .query_one(&COLUMN, &[&table, column])
                .await
                .expect("column lookup")
                .get(0);
            assert!(exists, "column {table}.{column} missing after migrations");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_databases_hold_the_migrated_schema() {
    let database = TestDatabase::new().await;
    let lease = database.pool().acquire().await.expect("lease");
    assert_tables(&lease).await;
    assert_columns(&lease).await;
    lease
        .execute(
            &Statement::asset(
                "INSERT INTO members (slug, english_name, status, is_graduated, org, sync_source) VALUES ('smoke-test', 'Smoke Test', 'active', false, 'Hololive', 'manual')",
            ),
            &[],
        )
        .await
        .expect("insert member");
    let count: i64 = lease
        .query_one(
            &Statement::asset("SELECT count(*) FROM members WHERE slug = 'smoke-test'"),
            &[],
        )
        .await
        .expect("count members")
        .get(0);
    assert_eq!(count, 1);
    let roles: bool = lease.query_one(&ROLES, &[]).await.expect("roles").get(0);
    assert!(roles, "fixture roles are missing from the template clone");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_runtime_role_gets_the_production_default_privileges() {
    let database = TestDatabase::new().await;
    let lease = database.pool().acquire().await.expect("lease");
    let granted: bool = lease
        .query_one(&PRIVILEGES, &[])
        .await
        .expect("privileges")
        .get(0);
    assert!(granted);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_database_is_isolated() {
    let (first, second) = tokio::join!(TestDatabase::new(), TestDatabase::new());
    let a = first.pool().acquire().await.expect("lease a");
    let b = second.pool().acquire().await.expect("lease b");
    let name_a: String = a.query_one(&DATABASE, &[]).await.expect("db a").get(0);
    let name_b: String = b.query_one(&DATABASE, &[]).await.expect("db b").get(0);
    assert_ne!(name_a, name_b);
    a.execute(&INSERT_SETTING, &[]).await.expect("insert a");
    let count: i64 = b
        .query_one(&COUNT_SETTINGS, &[])
        .await
        .expect("count b")
        .get(0);
    assert_eq!(count, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reapplying_migrations_to_a_clone_changes_nothing() {
    let database = TestDatabase::new().await;
    apply_migrations(database.pool())
        .await
        .expect("reapply migrations");
    let files = read_migrations(&migrations_dir()).expect("migrations");
    let lease = database.pool().acquire().await.expect("lease");
    let receipts: i64 = lease
        .query_one(&RECEIPTS, &[])
        .await
        .expect("receipts")
        .get(0);
    assert_eq!(usize::try_from(receipts).expect("count"), files.len());
}
