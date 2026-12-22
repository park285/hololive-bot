#![expect(clippy::disallowed_types, reason = "tests start the broker binary")]

mod golden;
mod health;
mod listener;
mod signals;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{Stderr, report_serve_error, run};
use crate::pobroker::{ExitReason, ServeError};

const COMMAND_HELPER: &str = "PO_BROKER_COMMAND_HELPER";
const COMMAND_HELPER_TEST: &str = "tests::command_helper";
const CHILD_LIMIT: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Captured {
    exit: u8,
    stdout: String,
    stderr: String,
}

fn capture(args: &[String]) -> Captured {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let stderr: Stderr = buffer.clone();
    let mut stdout = Vec::new();
    let exit = run(args, &mut stdout, &stderr);
    let stderr = buffer
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    Captured {
        exit,
        stdout: String::from_utf8(stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(stderr).expect("stderr is UTF-8"),
    }
}

#[test]
fn command_helper() {
    let Some(spec) = std::env::var_os(COMMAND_HELPER) else {
        return;
    };
    let (args, output): (Vec<String>, PathBuf) =
        serde_json::from_str(&spec.to_string_lossy()).expect("helper spec parses");
    let captured = serde_json::to_vec(&capture(&args)).expect("capture encodes");
    std::fs::write(output, captured).expect("capture is written");
    std::process::exit(0);
}

struct Spawned {
    child: Child,
    output: PathBuf,
    _dir: tempfile::TempDir,
}

impl Spawned {
    fn new(args: &[String]) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let output = dir.path().join("captured.json");
        let spec = serde_json::to_string(&(args, &output)).expect("helper spec encodes");
        let child = Command::new(std::env::current_exe().expect("test binary path"))
            .args(["--exact", COMMAND_HELPER_TEST, "--test-threads=1", "-q"])
            .env(COMMAND_HELPER, spec)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("command helper starts");
        Self {
            child,
            output,
            _dir: dir,
        }
    }

    fn finish(mut self) -> Captured {
        let status = wait_bounded(&mut self.child);
        assert!(status.success(), "command helper failed: {status}");
        let captured = std::fs::read(&self.output).expect("capture is readable");
        serde_json::from_slice(&captured).expect("capture parses")
    }
}

impl Drop for Spawned {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.child.kill().ok();
            self.child.wait().ok();
        }
    }
}

fn wait_bounded(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + CHILD_LIMIT;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("child status is readable") {
            return status;
        }
        sleep(Duration::from_millis(10));
    }
    child.kill().expect("hung child is killed");
    panic!("child did not exit within {CHILD_LIMIT:?}");
}

fn concrete(args: &[String], dir: &Path) -> Vec<String> {
    args.iter()
        .map(|arg| {
            arg.replace("{{dir}}", &dir.to_string_lossy())
                .replace("{{fake}}", crate::testkit::FAKE_NODE_DIR)
        })
        .collect()
}

fn mask_generation(text: &str) -> String {
    text.split(' ')
        .map(|word| match word.strip_prefix("generation=") {
            Some(rest) if rest.trim_end().len() == 36 => {
                format!("generation={{{{generation}}}}{}", &rest[36..])
            }
            _ => word.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

#[test]
fn startup_failure_with_worker_stderr_serializes_diagnostic_and_exit_lines_to_injected_stderr() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("b.sock");
    let args = strings(&[
        "-socket",
        &socket.to_string_lossy(),
        "-node",
        &crate::testkit::fake_node("failing-startup"),
    ]);
    let captured = Spawned::new(&args).finish();
    assert_eq!((captured.exit, captured.stdout.as_str()), (1, ""));

    let lines: Vec<&str> = captured.stderr.lines().collect();
    assert_eq!(lines.len(), 3, "unexpected stderr: {:?}", captured.stderr);
    let diagnostic: serde_json::Value =
        serde_json::from_str(lines[0]).expect("first line is diagnostic json");
    assert_eq!(
        (
            diagnostic["event"].as_str(),
            diagnostic["reason"].as_str(),
            diagnostic["exit_code"].as_i64(),
            diagnostic["stderr_truncated"].as_bool(),
            diagnostic["stderr_tail"].as_str(),
        ),
        (
            Some("po_broker_worker_diagnostic"),
            Some("startup_failed"),
            Some(17),
            Some(false),
            Some("worker boot error\n"),
        )
    );
    assert_eq!(
        (lines[1], mask_generation(lines[2])),
        (
            "po-broker startup_failure=unclassified cause=\"worker failed\"",
            "po-broker exit reason=startup_failed generation={{generation}}".to_owned(),
        )
    );
}

#[test]
fn serve_failure_reports_the_accept_error_on_one_line() {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let stderr: Stderr = buffer.clone();
    let error = ServeError::Serve {
        accept: Some(std::io::Error::other("first\nsecond")),
        retire: None,
    };
    report_serve_error(&stderr, Some(ExitReason::ListenerFailed), &error);
    let written = buffer
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(
        String::from_utf8(written).expect("stderr is UTF-8"),
        "po-broker serve_failure cause=\"accept: first\\nsecond\"\n"
    );
}
