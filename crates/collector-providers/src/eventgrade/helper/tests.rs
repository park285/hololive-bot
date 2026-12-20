use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use super::{GameClient, Helper, HelperError, bootstrap};
use crate::eventgrade::secret::{self, GameConfig};
use crate::eventgrade::wire::BorderQuery;

const VALID: &str = r#"{"app_version":"fixture","api_secret":"fixture-secret","credentials":{"jp":"j","us":"u","as":"a"}}"#;
const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../hololive/hololive-collector/eventgrade/server.mjs"
);

fn write_secret(dir: &Path, data: &str, mode: u32) -> PathBuf {
    let path = dir.join("bundle");
    std::fs::write(&path, data).expect("write secret");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("chmod");
    path
}

fn read(data: &str, mode: u32) -> Result<GameConfig, HelperError> {
    let dir = TempDir::new().expect("dir");
    secret::read(&write_secret(dir.path(), data, mode))
}

#[test]
fn secret_file_rejects_shared_modes_and_malformed_credentials() {
    assert!(read(VALID, 0o400).is_ok());
    assert!(read(VALID, 0o440).is_ok());
    let cases = [
        (VALID.to_owned(), 0o600, HelperError::SecretNotPrivate),
        (VALID.to_owned(), 0o444, HelperError::SecretNotPrivate),
        (
            VALID.replace(r#","as":"a""#, ""),
            0o400,
            HelperError::SecretDocument,
        ),
        (
            VALID.replace(r#""as":"a""#, r#""as":"""#),
            0o400,
            HelperError::SecretCredentials,
        ),
        (
            VALID.replace(r#""us":"u""#, r#""us":"j""#),
            0o400,
            HelperError::SecretCredentials,
        ),
        (
            VALID.replace(r#""jp":"j""#, r#""jp":"j k""#),
            0o400,
            HelperError::SecretCredentials,
        ),
        (
            VALID.replace(r#""jp":"#, r#""jp":"j","jp":"#),
            0o400,
            HelperError::SecretDocument,
        ),
        (
            VALID.replace(r#""jp":"#, r#""url":"forbidden","jp":"#),
            0o400,
            HelperError::SecretDocument,
        ),
        (" ".repeat(16385), 0o400, HelperError::SecretNotPrivate),
    ];
    for (data, mode, want) in cases {
        let error = read(&data, mode).err().expect("rejected");
        assert_eq!(error, want, "{data:?} {mode:o}");
        assert!(!error.to_string().contains("fixture-secret"));
        assert!(!format!("{error:?}").contains("fixture-secret"));
    }
}

#[test]
fn secret_file_rejects_symlinks_and_missing_files() {
    let dir = TempDir::new().expect("dir");
    let target = write_secret(dir.path(), VALID, 0o400);
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    assert_eq!(
        secret::read(&link).err(),
        Some(HelperError::SecretUnavailable)
    );
    assert_eq!(
        secret::read(&dir.path().join("missing")).err(),
        Some(HelperError::SecretUnavailable)
    );
}

async fn serve_once(
    listener: UnixListener,
    status: &'static str,
    content_type: &'static str,
    body: String,
) {
    let (stream, _) = listener.accept().await.expect("accept");
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("head");
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().expect("length");
        }
        if line == "\r\n" {
            break;
        }
    }
    let mut request = vec![0; length];
    reader.read_exact(&mut request).await.expect("body");
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    reader
        .get_mut()
        .write_all(response.as_bytes())
        .await
        .expect("reply");
}

async fn bootstrap_reply(
    status: &'static str,
    content_type: &'static str,
    body: String,
) -> Result<(), HelperError> {
    let dir = TempDir::new().expect("dir");
    let socket = dir.path().join("s");
    let listener = UnixListener::bind(&socket).expect("bind");
    let server = tokio::spawn(serve_once(listener, status, content_type, body));
    let config = read(VALID, 0o400).expect("config");
    let outcome = bootstrap(&socket, &config).await;
    server.await.expect("server");
    outcome
}

type Reply = (&'static str, &'static str, String, HelperError);

const JSON: &str = "application/json";

fn rejected(status: u16, reason: Option<&str>) -> HelperError {
    HelperError::Rejected {
        status,
        reason: reason.map(str::to_owned),
    }
}

fn replies() -> [Reply; 8] {
    let ok = "200 OK";
    [
        (
            ok,
            JSON,
            r#"{"version":2,"status":"ready"}"#.to_owned(),
            HelperError::ProtocolMismatch,
        ),
        (
            ok,
            JSON,
            r#"{"version":1,"status":"starting"}"#.to_owned(),
            HelperError::NotReady,
        ),
        (
            ok,
            JSON,
            r#"{"version":1,"status":"ready","unexpected":true}"#.to_owned(),
            HelperError::ResponseInvalid,
        ),
        (
            ok,
            JSON,
            r#"{"version":1,"status":true}"#.to_owned(),
            HelperError::ResponseInvalid,
        ),
        (ok, JSON, "x".repeat(131_073), HelperError::ResponseInvalid),
        (
            ok,
            "application/json; charset=utf-8",
            r#"{"version":1,"status":"ready"}"#.to_owned(),
            rejected(200, None),
        ),
        (
            "400 Bad Request",
            JSON,
            r#"{"version":1,"status":"invalid_bootstrap"}"#.to_owned(),
            rejected(400, Some("invalid_bootstrap")),
        ),
        (
            "502 Bad Gateway",
            JSON,
            r#"{"version":1,"status":"Upstream secret"}"#.to_owned(),
            rejected(502, None),
        ),
    ]
}

#[tokio::test]
async fn bootstrap_rejects_mismatched_protocol_and_oversized_responses() {
    let ready = bootstrap_reply(
        "200 OK",
        JSON,
        r#"{"version":1,"status":"ready"}"#.to_owned(),
    )
    .await;
    assert_eq!(ready, Ok(()));
    for (status, content_type, body, want) in replies() {
        assert_eq!(
            bootstrap_reply(status, content_type, body).await,
            Err(want),
            "{status}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shipped_server_bootstraps_rejects_invalid_requests_and_closes() {
    let path = std::env::var_os("PATH").expect("PATH is set");
    let node = std::env::split_paths(&path)
        .map(|dir| dir.join("node"))
        .find(|candidate| candidate.is_file())
        .expect("node is on PATH for the event grade helper tests");
    let dir = TempDir::new().expect("dir");
    let secret = write_secret(dir.path(), VALID, 0o400);
    let helper = Helper::open(&node, Path::new(SCRIPT), &secret)
        .await
        .expect("open");
    let runtime = helper.runtime.path.clone();
    let query = BorderQuery {
        region: "jp".to_owned(),
        event_id: "ev 1".to_owned(),
        chapter_id: "ch1".to_owned(),
        final_after: hololive_shared::rfc3339::Timestamp::default(),
        binding_observed_at: hololive_shared::rfc3339::Timestamp::default(),
    };
    let rejected = (&helper).border(&query).await.err();
    assert_eq!(
        rejected,
        Some(HelperError::Rejected {
            status: 400,
            reason: Some("invalid_request".to_owned())
        })
    );
    assert_eq!(helper.close().await, Ok(()));
    assert!(helper.exited());
    assert!(!runtime.exists());
}
