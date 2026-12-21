use std::time::Duration;

use envutil::Env;
use tempfile::TempDir;

use super::{Console, Exit, USAGE, run, table};
use crate::durability::{
    ManualReviewRow, ReplyOutboxEntry, ReplyOutboxRepository, ReplyPolicy, STORE_PATH_ENV, Store,
};

const OPERATOR: &str = "operator@example.com";

struct Admin {
    store: Store,
    env: Env,
    _dir: TempDir,
}

async fn admin() -> Admin {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("durable").join("bot-durable.db");
    let store = Store::open(path.clone()).await.expect("open store");
    let env = Env::from_pairs([(STORE_PATH_ENV, path.to_str().expect("utf-8 path"))]);
    Admin {
        store,
        env,
        _dir: dir,
    }
}

async fn invoke(env: &Env, args: &[&str]) -> (String, String, Exit) {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let exit = run(
        &args,
        env,
        &mut Console {
            stdout: &mut stdout,
            stderr: &mut stderr,
        },
    )
    .await;
    (
        String::from_utf8(stdout).expect("utf-8"),
        String::from_utf8(stderr).expect("utf-8"),
        exit,
    )
}

async fn manual_review_reply(store: &Store, ordinal: u64) -> i64 {
    let policy = ReplyPolicy::new(
        std::num::NonZeroU32::new(5).expect("non-zero"),
        Duration::from_hours(1),
    )
    .expect("policy");
    let outbox = ReplyOutboxRepository::new(store.clone(), policy);
    let client_request_id = format!("client-request-admin-{ordinal}");
    let entry = ReplyOutboxEntry {
        message_id: "message:admin".to_owned(),
        phase: "reply".to_owned(),
        ordinal,
        room_id: "room-1".to_owned(),
        payload: r#"{"kind":"text","message":"answer"}"#.to_owned(),
        images: Vec::new(),
        client_request_id: client_request_id.clone(),
    };
    outbox.insert(&entry).await.expect("insert");
    store
        .write(move |tx, _| {
            tx.query_row(
                "UPDATE bot_reply_outbox SET row_version = row_version + 1, status = 'manual_review', attempts = 5, first_attempt_at = created_at WHERE client_request_id = ?1 RETURNING id",
                [client_request_id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(crate::durability::TxError::from)
        })
        .await
        .expect("mark manual review")
}

#[tokio::test]
async fn malformed_invocations_print_the_usage_and_exit_2() {
    let env = Env::default();
    for args in [
        &[][..],
        &["replay"],
        &[
            "grant-replay",
            "--actor=operator@example.com",
            "--reason=incident",
        ],
        &["discard", "--outbox-id=1", "extra"],
        &["list-manual-review", "--limit=0"],
        &["list-manual-review", "--limit=1001"],
        &["list-manual-review", "--limit=x"],
        &["list-manual-review", "--view=invalid"],
        &["list-manual-review", "--view="],
        &["grant-replay", "--unknown=1"],
        &["grant-replay", "--outbox-id"],
    ] {
        let (stdout, stderr, exit) = invoke(&env, args).await;
        assert_eq!(exit, Exit::Usage, "{args:?}");
        assert_eq!(stdout, "");
        assert!(stderr.ends_with(&format!("\n\n{USAGE}\n")), "{stderr}");
    }
    let (_, stderr, _) = invoke(&env, &["replay"]).await;
    assert!(
        stderr.starts_with("unknown command \"replay\"\n\n"),
        "{stderr}"
    );
    let (_, stderr, _) = invoke(&env, &["discard", "--outbox-id=1", "extra"]).await;
    assert!(
        stderr.starts_with("discard takes no positional arguments, got 1\n"),
        "{stderr}"
    );
}

#[tokio::test]
async fn help_exits_cleanly() {
    let env = Env::default();
    let (stdout, _, exit) = invoke(&env, &["help"]).await;
    assert_eq!((stdout, exit), (format!("{USAGE}\n"), Exit::Ok));
    for args in [
        &["grant-replay", "--help"][..],
        &["list-manual-review", "-h"],
    ] {
        let (stdout, _, exit) = invoke(&env, args).await;
        assert_eq!((stdout, exit), (format!("{USAGE}\n"), Exit::Ok), "{args:?}");
    }
    assert_eq!(Exit::Usage.code(), 2);
}

#[tokio::test]
async fn integer_flags_accept_prefixed_and_grouped_digits() {
    let admin = admin().await;
    for limit in ["--limit=0x10", "--limit=1_000"] {
        let (_, stderr, exit) = invoke(&admin.env, &["list-manual-review", limit]).await;
        assert_eq!(exit, Exit::Ok, "{limit}: {stderr}");
    }
}

#[tokio::test]
async fn the_delivery_view_shows_only_the_route_and_manual_review_metadata() {
    let admin = admin().await;
    manual_review_reply(&admin.store, 0).await;
    for (ordinal, payload) in [
        (
            1,
            r#"{"response":{"body":"synthetic-body"},"callback":{"token":"test-field"}}"#,
        ),
        (2, r#"{"response":{"body":"synthetic-body"}}"#),
        (3, r#"{"response":null}"#),
    ] {
        official_review(&admin.store, ordinal, payload).await;
    }
    let (listing, stderr, exit) =
        invoke(&admin.env, &["list-manual-review", "--view=delivery"]).await;
    assert_eq!((exit, stderr.as_str()), (Exit::Ok, ""));
    let routes: Vec<Vec<_>> = listing
        .lines()
        .skip(1)
        .map(|line| line.split_whitespace().skip(1).take(2).collect())
        .collect();
    assert_eq!(
        routes,
        [
            ["iris", "reply"],
            ["kakao", "callback"],
            ["kakao", "push"],
            ["kakao", "unknown"]
        ]
    );
    for marker in [
        "synthetic-body",
        "test-field",
        "synthetic-room",
        "client-request",
        "untrusted-detail",
    ] {
        assert!(!listing.contains(marker));
    }
    let (limited, _, _) = invoke(
        &admin.env,
        &["list-manual-review", "--view=delivery", "--limit=1"],
    )
    .await;
    assert_eq!(limited.lines().count(), 2);
    admin.store.close().await.expect("close");
}

async fn official_review(store: &Store, ordinal: u64, payload: &'static str) -> i64 {
    let id = manual_review_reply(store, ordinal).await;
    store
        .write(move |tx, _| {
            tx.execute(
                "UPDATE bot_reply_outbox SET room_id = 'kakao:synthetic-room', payload = ?1,
            last_error = 'untrusted-detail', row_version = row_version + 1 WHERE id = ?2",
                sqlitedb::rusqlite::params![payload, id],
            )
            .map_err(crate::durability::TxError::from)
        })
        .await
        .expect("official row");
    id
}

#[tokio::test]
async fn iris_evidence_cannot_discard_an_official_manual_review() {
    let admin = admin().await;
    let id = official_review(&admin.store, 0, r#"{"response":{}}"#).await;
    let args = [
        "discard",
        "--outbox-id",
        &id.to_string(),
        "--actor",
        OPERATOR,
        "--reason=confirmed by another provider",
        "--observed-iris-state=not_found",
    ];
    let (stdout, _, exit) = invoke(&admin.env, &args).await;
    assert_eq!(
        (stdout.as_str(), exit),
        ("outcome=invalid_iris_state\n", Exit::Failed)
    );
    let (status, payload_kept, audit_count) = admin
        .store
        .write(move |tx, _| {
            tx.query_row(
                "SELECT status, payload IS NOT NULL,
            (SELECT count(*) FROM bot_reply_outbox_resolution_audit WHERE outbox_id = ?1)
            FROM bot_reply_outbox WHERE id = ?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, bool>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .map_err(crate::durability::TxError::from)
        })
        .await
        .expect("review");
    assert_eq!(
        (status.as_str(), payload_kept, audit_count),
        ("manual_review", true, 0)
    );
    admin.store.close().await.expect("close");
}

#[tokio::test]
async fn operator_decisions_apply_to_the_attached_store() {
    let admin = admin().await;
    let replay_id = manual_review_reply(&admin.store, 0).await;
    let discard_id = manual_review_reply(&admin.store, 1).await;
    let (listed, _, exit) = invoke(&admin.env, &["list-manual-review"]).await;
    assert_eq!(exit, Exit::Ok);
    assert!(listed.contains("client-request-admin-0") && listed.contains("client-request-admin-1"));
    assert!(
        !listed.contains("answer"),
        "the listing never prints reply payloads"
    );
    let grant = [
        "grant-replay".to_owned(),
        format!("--outbox-id={replay_id}"),
        format!("--actor={OPERATOR}"),
        "--reason=incident replay".to_owned(),
    ];
    let grant: Vec<&str> = grant.iter().map(String::as_str).collect();
    assert_eq!(
        invoke(&admin.env, &grant).await,
        ("outcome=replayed\n".to_owned(), String::new(), Exit::Ok)
    );
    let (stdout, _, exit) = invoke(&admin.env, &grant).await;
    assert_eq!(
        (stdout.as_str(), exit),
        ("outcome=not_manual_review\n", Exit::Failed)
    );
    let id = discard_id.to_string();
    let discard = [
        "discard",
        "--outbox-id",
        &id,
        "-actor",
        OPERATOR,
        "--reason=incident discard",
        "--observed-iris-state=not_found",
    ];
    let (stdout, _, exit) = invoke(&admin.env, &discard).await;
    assert_eq!((stdout.as_str(), exit), ("outcome=discarded\n", Exit::Ok));
    let statuses = admin
        .store
        .write(|tx, _| {
            let mut statement = tx.prepare("SELECT status FROM bot_reply_outbox ORDER BY id")?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok::<_, crate::durability::TxError>(rows)
        })
        .await
        .expect("statuses");
    assert_eq!(statuses, ["pending", "discarded"]);
}

#[tokio::test]
async fn a_missing_store_path_fails_the_command() {
    let env = Env::from_pairs([(STORE_PATH_ENV, "")]);
    let args = [
        "grant-replay",
        "--outbox-id=1",
        "--actor=operator@example.com",
        "--reason=incident replay",
    ];
    let (stdout, stderr, exit) = invoke(&env, &args).await;
    assert_eq!((stdout.as_str(), exit), ("", Exit::Failed));
    assert_eq!(
        stderr,
        "grant-replay: load bot durable store path: BOT_DURABLE_STORE_PATH must be a clean absolute path, got \"\"\n"
    );
}

fn row(id: i64, iris_request_id: &str, last_error: &str) -> ManualReviewRow {
    ManualReviewRow {
        id,
        client_request_id: format!("hololive:v1:message:m-{id}:reply:0"),
        iris_request_id: iris_request_id.to_owned(),
        attempts: 5,
        operator_replay_grants: 1,
        created_at: time::macros::datetime!(2026-08-01 09:30:15.250 +09:00),
        updated_at: time::macros::datetime!(2026-08-02 00:00:00 UTC),
        last_error: last_error.to_owned(),
    }
}

#[test]
fn the_listing_aligns_manual_review_columns() {
    let listing = table::requests(vec![
        row(7, "", "응답 확인 실패"),
        row(12345, "iris-req-1", ""),
    ]);
    assert_eq!(listing, LISTING);
}

const LISTING: &str = "id     client_request_id                    iris_request_id  attempts  replay_grants  created_at            updated_at            last_error\n7      hololive:v1:message:m-7:reply:0                       5         1              2026-08-01T00:30:15Z  2026-08-02T00:00:00Z  응답 확인 실패\n12345  hololive:v1:message:m-12345:reply:0  iris-req-1       5         1              2026-08-01T00:30:15Z  2026-08-02T00:00:00Z  \n";
