use hololive_shared::postgres::{Querier, SqlState, Statement};

use super::{lease, rejected};
use crate::TestDatabase;

const KEY: &str = "CMD_HELP";
const INSERT_OVERRIDE: Statement = Statement::asset(
    "INSERT INTO notification_templates(template_key, channel_id, body, format_variant)
     VALUES ($1, 'format-override', '본문', 'plain')",
);
const DUPLICATE_DEFAULT: Statement = Statement::asset(
    "INSERT INTO notification_templates(template_key, body, format_variant) VALUES ($1, '중복', 'richtext')",
);
const DUPLICATE_CHANNEL: Statement = Statement::asset(
    "INSERT INTO notification_templates(template_key, channel_id, body, format_variant)
     VALUES ($1, 'format-override', '중복', 'plain')",
);
const UNKNOWN_FORMAT: Statement = Statement::asset(
    "INSERT INTO notification_templates(template_key, channel_id, body, format_variant)
     VALUES ($1, 'other', '본문', 'markdown')",
);
const INSERT_CHANNEL: Statement = Statement::asset(
    "INSERT INTO notification_templates(template_key, channel_id, body) VALUES ($1, 'other-format', '본문')",
);
const SWITCH_FORMAT: Statement = Statement::asset(
    "UPDATE notification_templates SET format_variant = 'richtext'
     WHERE template_key = $1 AND channel_id = 'other-format' RETURNING row_version",
);
const INSERT_VERSIONED: Statement = Statement::asset(
    "INSERT INTO notification_templates(template_key, body) VALUES ('VERSION_TEST', 'original')
     RETURNING id, row_version",
);
const FORCE_VERSION: Statement = Statement::asset(
    "UPDATE notification_templates SET body = $1, updated_at = '2000-01-01', row_version = 999
     WHERE id = $2 RETURNING row_version",
);
const ROLLED_BACK_EDIT: Statement =
    Statement::asset("UPDATE notification_templates SET body = 'rolled back' WHERE id = $1");
const VERSIONED: Statement =
    Statement::asset("SELECT body, row_version FROM notification_templates WHERE id = $1");
const MOVE_CHANNEL: Statement = Statement::asset(
    "UPDATE notification_templates SET channel_id = 'new-channel' WHERE id = $1 RETURNING row_version",
);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn template_formats_are_unique_per_scope_and_known() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    lease
        .execute(&INSERT_OVERRIDE, &[&KEY])
        .await
        .expect("channel override");
    for (statement, constraint, code) in [
        (
            &DUPLICATE_DEFAULT,
            "ux_notification_templates_default_format",
            SqlState::UNIQUE_VIOLATION,
        ),
        (
            &DUPLICATE_CHANNEL,
            "ux_notification_templates_channel_format",
            SqlState::UNIQUE_VIOLATION,
        ),
        (
            &UNKNOWN_FORMAT,
            "notification_templates_format_variant_check",
            SqlState::CHECK_VIOLATION,
        ),
    ] {
        let refused = rejected(lease.execute(statement, &[&KEY]).await, &code, constraint);
        assert_eq!(refused.constraint(), Some(constraint));
    }
    lease
        .execute(&INSERT_CHANNEL, &[&KEY])
        .await
        .expect("channel template");
    let version: i64 = lease
        .query_one(&SWITCH_FORMAT, &[&KEY])
        .await
        .expect("switch format")
        .get(0);
    assert_eq!(version, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn template_row_versions_count_only_committed_changes() {
    let database = TestDatabase::new().await;
    let mut lease = lease(&database).await;
    let row = lease
        .query_one(&INSERT_VERSIONED, &[])
        .await
        .expect("insert template");
    let (id, version): (i64, i64) = (row.get(0), row.get(1));
    assert_eq!(version, 1);
    for (body, want) in [("original", 1_i64), ("changed", 2), ("original", 3)] {
        let version: i64 = lease
            .query_one(&FORCE_VERSION, &[&body, &id])
            .await
            .expect("edit template")
            .get(0);
        assert_eq!(version, want, "{body}");
    }
    let tx = lease.transaction().await.expect("begin");
    tx.execute(&ROLLED_BACK_EDIT, &[&id])
        .await
        .expect("edit inside rollback");
    tx.rollback().await.expect("rollback");
    let row = lease.query_one(&VERSIONED, &[&id]).await.expect("reload");
    assert_eq!(
        (row.get::<_, String>(0), row.get::<_, i64>(1)),
        ("original".to_owned(), 3)
    );
    let version: i64 = lease
        .query_one(&MOVE_CHANNEL, &[&id])
        .await
        .expect("move channel")
        .get(0);
    assert_eq!(version, 4);
}
