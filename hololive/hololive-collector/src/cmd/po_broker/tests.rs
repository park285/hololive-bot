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

use super::{Stderr, run};

const COMMAND_HELPER: &str = "PO_BROKER_COMMAND_HELPER";
const COMMAND_HELPER_TEST: &str = "cmd::po_broker::tests::command_helper";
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
