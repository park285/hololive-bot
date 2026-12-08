#![expect(
    clippy::disallowed_types,
    reason = "signal tests start child processes"
)]

use std::io::{self, Read};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process, kill_process_group, test_kill_process};
use signal_hook::consts::{SIGINT, SIGTERM};

use hololive_process::signal::ignored;

use super::super::{Stderr, run};
use super::{CHILD_LIMIT, mask_generation, strings, wait_bounded};
use crate::testkit::fake_node;

const HELPER: &str = "PO_BROKER_SIGNAL_HELPER";
const HELPER_TEST: &str = "tests::signals::signal_helper";
const LINE: &str = "po-broker exit reason=signal generation={{generation}}\n";
const PLAIN: &str = r#"exec "$0" "$@""#;
const IGNORING_SIGINT: &str = r#"trap '' INT; exec "$0" "$@""#;

#[test]
fn signal_helper() {
    let Some(args) = std::env::var_os(HELPER) else {
        return;
    };
    let args: Vec<String> =
        serde_json::from_str(&args.to_string_lossy()).expect("helper args parse");
    let stderr: Stderr = Arc::new(Mutex::new(io::stderr()));
    let exit = run(&args, &mut io::stdout(), &stderr);
    std::process::exit(i32::from(exit));
}

#[derive(Debug, PartialEq, Eq)]
struct Ending {
    signal: Option<i32>,
    stderr: String,
    worker_alive: bool,
    socket_left: bool,
}

fn recorded_worker(record: &Path) -> Pid {
    let deadline = Instant::now() + CHILD_LIMIT;
    while Instant::now() < deadline {
        if let Some(pid) = std::fs::read_to_string(record)
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .and_then(Pid::from_raw)
        {
            return pid;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("worker never recorded its pid");
}

fn dies_by(script: &str, node: &str, send: &[Signal]) -> Ending {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("worker.sock");
    let record = dir.path().join("worker.pid");
    let args = strings(&[
        "-socket",
        &socket.to_string_lossy(),
        "-node",
        &fake_node(node),
        "-worker",
        &record.to_string_lossy(),
    ]);
    let helper = std::env::current_exe().expect("test binary path");
    let mut shell = strings(&["-c", script]);
    shell.push(helper.to_string_lossy().into_owned());
    shell.extend(strings(&["--exact", HELPER_TEST, "--test-threads=1", "-q"]));
    let mut child = Command::new("/bin/sh")
        .args(&shell)
        .env(HELPER, serde_json::to_string(&args).expect("args encode"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("helper starts");
    let worker = recorded_worker(&record);
    let pid = Pid::from_raw(i32::try_from(child.id()).expect("pid fits")).expect("pid is positive");
    for &sig in send {
        kill_process(pid, sig).expect("signal delivered");
    }
    let status = wait_bounded(&mut child);
    let worker_alive = test_kill_process(worker).is_ok();
    if worker_alive {
        kill_process_group(worker, Signal::KILL).ok();
    }
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("helper stderr")
        .read_to_string(&mut stderr)
        .expect("stderr read");
    Ending {
        signal: status.signal(),
        stderr: mask_generation(&stderr),
        worker_alive,
        socket_left: socket.exists(),
    }
}

fn retired_by(signal: i32) -> Ending {
    Ending {
        signal: Some(signal),
        stderr: LINE.to_owned(),
        worker_alive: false,
        socket_left: false,
    }
}

#[test]
fn termination_stops_the_worker_then_is_reraised() {
    assert_eq!(
        dies_by(PLAIN, "recording", &[Signal::TERM]),
        retired_by(SIGTERM)
    );
}

#[test]
fn termination_during_startup_stops_the_loading_worker() {
    assert_eq!(
        dies_by(PLAIN, "recording-silent", &[Signal::TERM]),
        retired_by(SIGTERM)
    );
}

#[test]
fn interrupt_stops_the_worker_then_is_reraised() {
    if ignored(SIGINT).expect("signal mask readable") {
        return;
    }
    assert_eq!(
        dies_by(PLAIN, "recording", &[Signal::INT]),
        retired_by(SIGINT)
    );
}

#[test]
fn inherited_ignored_interrupt_stays_ignored() {
    assert_eq!(
        dies_by(IGNORING_SIGINT, "recording", &[Signal::INT, Signal::TERM]),
        retired_by(SIGTERM)
    );
}

#[test]
fn a_second_termination_exits_by_that_signal_after_stopping_the_worker() {
    let ending = dies_by(PLAIN, "recording", &[Signal::TERM, Signal::TERM]);
    assert_eq!(ending.signal, Some(SIGTERM));
    assert_eq!(ending.stderr, LINE);
    assert!(!ending.worker_alive);
}

#[test]
fn a_second_termination_during_retirement_still_removes_the_socket() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("worker.sock");
    let record = dir.path().join("worker.pid");
    let holder_record = dir.path().join("worker.pid.holder");
    let args = strings(&[
        "-socket",
        &socket.to_string_lossy(),
        "-node",
        &fake_node("recording-lingering"),
        "-worker",
        &record.to_string_lossy(),
    ]);
    let helper = std::env::current_exe().expect("test binary path");
    let mut child = Command::new(helper)
        .args(["--exact", HELPER_TEST, "--test-threads=1", "-q"])
        .env(HELPER, serde_json::to_string(&args).expect("args encode"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("helper starts");
    let worker = recorded_worker(&record);
    let holder = recorded_worker(&holder_record);
    let deadline = Instant::now() + CHILD_LIMIT;
    while !socket.exists() {
        assert!(Instant::now() < deadline, "socket never appeared");
        thread::sleep(Duration::from_millis(1));
    }
    let pid = Pid::from_raw(i32::try_from(child.id()).expect("pid fits")).expect("pid is positive");
    kill_process(pid, Signal::TERM).expect("first signal delivered");
    while test_kill_process(worker).is_ok() {
        assert!(
            Instant::now() < deadline,
            "worker survived the first signal"
        );
        thread::yield_now();
    }
    kill_process(pid, Signal::TERM).expect("second signal delivered");
    let status = wait_bounded(&mut child);
    kill_process(holder, Signal::KILL).ok();
    assert_eq!(status.signal(), Some(SIGTERM));
    assert!(!socket.exists());
}
