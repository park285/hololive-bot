use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use tokio::net::UnixStream;
use tokio::time::sleep;

use super::{Captured, Spawned, concrete, mask_generation, strings};
use crate::testkit::{Client, Outgoing, fake_node};

const GOLDEN: &str = include_str!("../../../../testdata/po_broker.jsonl");
const GENERATION: &str = "{{generation}}";
const HEADERS: [&str; 6] = [
    "Content-Type",
    "Cache-Control",
    "X-Content-Type-Options",
    "Content-Length",
    "Connection",
    "Transfer-Encoding",
];

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Record {
    Args {
        args: Vec<String>,
        exit: u8,
        stdout: String,
        stderr: String,
    },
    Http {
        method: String,
        path: String,
        content_type: Option<String>,
        body: Option<String>,
        status: u16,
        headers: serde_json::Map<String, Value>,
        response: String,
    },
    Exit {
        exit: u8,
        stderr: String,
    },
}

fn records() -> Vec<Record> {
    GOLDEN
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden record parses"))
        .collect()
}

fn replay_args(args: &[String]) -> Captured {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut captured = Spawned::new(&concrete(args, dir.path())).finish();
    captured.stderr = mask_generation(&captured.stderr);
    captured
}

#[test]
fn arguments_and_early_failures_match_the_go_command() {
    let mut checked = 0;
    for record in records() {
        if let Record::Args {
            args,
            exit,
            stdout,
            stderr,
        } = record
        {
            let expected = Captured {
                exit,
                stdout,
                stderr,
            };
            assert_eq!(replay_args(&args), expected, "{args:?}");
            checked += 1;
        }
    }
    assert!(checked > 60);
}

async fn wait_for(socket: &Path) -> Client<UnixStream> {
    for _ in 0..200 {
        if let Ok(stream) = UnixStream::connect(socket).await {
            return Client::new(stream);
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!("broker never listened on {}", socket.display());
}

async fn replay(client: &mut Client<UnixStream>, generation: &str, record: Record) {
    let Record::Http {
        method,
        path,
        content_type,
        body,
        status,
        headers,
        response,
    } = record
    else {
        return;
    };
    let body = body.map(|body| body.replace(GENERATION, generation));
    let exchange = client
        .send(Outgoing {
            method: &method,
            path: &path,
            content_type: content_type.as_deref(),
            body: body.as_deref().map(str::as_bytes),
        })
        .await
        .expect("exchange completes");
    let label = format!("{method} {path} {body:?}");
    assert_eq!(exchange.status, status, "{label}");
    for name in HEADERS {
        assert_eq!(
            exchange.header(name),
            headers[name].as_str(),
            "{label} {name}"
        );
    }
    let text = String::from_utf8(exchange.body).expect("response is UTF-8");
    assert_eq!(text.replace(generation, GENERATION), response, "{label}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_exchanges_match_the_go_broker() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("worker.sock");
    let args = strings(&[
        "-socket",
        &socket.to_string_lossy(),
        "-node",
        &fake_node("golden"),
        "-worker",
        "unused",
    ]);
    let command = Spawned::new(&args);
    let mut client = wait_for(&socket).await;
    let generation = client
        .json("GET", "/health", "")
        .await
        .expect("health")
        .json()["generation"]
        .as_str()
        .expect("generation")
        .to_owned();
    let mut ending = None;
    for record in records() {
        match record {
            Record::Http { .. } => replay(&mut client, &generation, record).await,
            Record::Exit { exit, stderr } => ending = Some((exit, stderr)),
            Record::Args { .. } => {}
        }
    }
    let captured = tokio::task::spawn_blocking(move || command.finish())
        .await
        .expect("command finishes");
    let ending = ending.expect("golden has an exit record");
    assert_eq!((captured.exit, mask_generation(&captured.stderr)), ending);
    assert!(!socket.exists(), "socket path survived shutdown");
}
