use std::time::Duration;

use envutil::Env;
use sqlitedb::rusqlite::params_from_iter;

use super::fixture::{self, Fixture, Param};
use crate::bot::durability::error::TxError;
use workercontract::AdmissionResult;

use crate::bot::durability::{InboxRepository, Operation, WriteOptions};
use crate::bot::durability::{
    MESSAGE_IDENTITY_PREFIX, STORE_PATH_ENV, Store, StorePathError, message_identity,
    store_options, store_path,
};

const MIGRATION_SHA256: &str = "67B2EB8442BB7975A67ED1C91560DD119FA89B5D311FD24C70FFEBE3269C23A6";

pub(super) async fn query_plan(fixture: &Fixture, query: &str, args: Vec<Param>) -> Vec<String> {
    let args = fixture::values(args);
    let explain = format!("EXPLAIN QUERY PLAN {query}");
    fixture
        .store
        .write(move |tx, _| {
            let mut statement = tx.prepare(&explain)?;
            let rows = statement
                .query_map(params_from_iter(args), |row| row.get::<_, String>(3))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok::<_, TxError>(rows)
        })
        .await
        .expect("explain query plan")
}

pub(super) fn uses_index(details: &[String], relation: &str) -> bool {
    details.iter().any(|detail| {
        detail.starts_with(&format!("SEARCH {relation} USING INDEX "))
            || detail.starts_with(&format!("SEARCH {relation} USING COVERING INDEX "))
    })
}

#[tokio::test]
async fn the_migration_ledger_records_the_go_compatible_name_and_digest() {
    let fixture = fixture::open().await;
    let (version, name, digest) = fixture
        .row(
            "SELECT version, name, hex(sha256) FROM sqlitedb_migrations",
            vec![],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .await;
    assert_eq!(
        (version, name.as_str(), digest.as_str()),
        (1, "0001_bot_plane.sql", MIGRATION_SHA256)
    );
    fixture.store.close().await.expect("close");
    let reopened = Store::open(fixture.path.clone())
        .await
        .expect("reopen applies nothing new");
    reopened.ping().await.expect("ping");
    reopened.close().await.expect("close reopened");
}

#[tokio::test]
async fn attach_shares_the_owner_file() {
    let fixture = fixture::open().await;
    let attached = Store::attach(fixture.path.clone()).await.expect("attach");
    attached.ping().await.expect("ping attached");
    attached.close().await.expect("close attached");
    assert!(
        Store::attach(fixture.path.with_file_name("missing.db"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn an_expired_write_deadline_maps_to_a_failed_admission() {
    let fixture = fixture::open().await;
    let past = tokio::time::Instant::now()
        .checked_sub(Duration::from_secs(1))
        .expect("instant in range");
    let store = fixture.store.with_write(WriteOptions {
        deadline: Some(past),
        ..WriteOptions::default()
    });
    let error = InboxRepository::new(store)
        .admit(&fixture::message(
            "message:deadline",
            "room-1",
            "room:room-1",
        ))
        .await
        .expect_err("expired deadline");
    assert!(error.is_deadline() && !error.is_commit_unknown());
    assert_eq!(
        (error.reason(), error.admission(), error.operation()),
        (
            "context_deadline_exceeded",
            AdmissionResult::Failed,
            Some(Operation::AdmitInbox)
        )
    );
    let text = error.to_string();
    assert!(
        text.starts_with("admit webhook inbox row: message_token=anon:"),
        "{text}"
    );
    assert!(
        text.ends_with(" reason=context_deadline_exceeded"),
        "{text}"
    );
    assert_eq!(
        fixture
            .int("SELECT count(*) FROM bot_webhook_inbox", vec![])
            .await,
        0
    );
}

#[test]
fn store_options_match_the_go_store() {
    let options = store_options("/srv/bot/bot-durable.db".into());
    assert_eq!(options.read_connections, 4);
    assert_eq!(options.connection_max_idle, Duration::from_secs(30));
    assert_eq!(options.busy_timeout, Duration::from_secs(5));
    assert_eq!(options.journal_size_limit, 64 * 1024 * 1024);
    assert_eq!(options.checkpoint_interval, Duration::from_mins(5));
}

#[test]
fn store_path_requires_a_clean_absolute_path() {
    let env = |value: &str| Env::from_vars([(STORE_PATH_ENV, value)]);
    assert_eq!(
        store_path(&env("/srv/bot/bot-durable.db")).expect("valid path"),
        std::path::PathBuf::from("/srv/bot/bot-durable.db")
    );
    for invalid in [
        "",
        "relative.db",
        "/srv/../bot.db",
        "/srv/./bot.db",
        "/srv/bot/",
    ] {
        assert!(
            matches!(
                store_path(&env(invalid)),
                Err(StorePathError::NotCleanAbsolute(_))
            ),
            "{invalid:?}"
        );
    }
    assert!(matches!(
        store_path(&Env::default()),
        Err(StorePathError::NotCleanAbsolute(_))
    ));
}

#[test]
fn message_identity_normalization_is_idempotent() {
    for (raw, want) in [
        ("", ""),
        ("   ", ""),
        ("m-1", "message:m-1"),
        ("  m-1  ", "message:m-1"),
        ("message:m-1", "message:m-1"),
        ("  message:m-1  ", "message:m-1"),
        ("message:message:x", "message:message:x"),
    ] {
        assert_eq!(message_identity(raw), want, "{raw:?}");
    }
    assert_eq!(MESSAGE_IDENTITY_PREFIX, "message:");
}

#[test]
fn column_text_is_clamped_with_a_size_suffix_on_a_char_boundary() {
    use crate::bot::durability::identity::clamp_column_text;
    assert_eq!(clamp_column_text("short", 64), "short");
    let clamped = clamp_column_text(&"가".repeat(4000), 64);
    assert_eq!(
        clamped,
        format!("{}...[truncated from 12000 bytes]", "가".repeat(11))
    );
    assert_eq!(clamp_column_text(&"e".repeat(9000), 16), "...[truncated fr");
}
