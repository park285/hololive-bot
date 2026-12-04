use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use rustix::process::{Pid, Signal, kill_process};
use signal_hook::consts::{SIGINT, SIGTERM};

use hololive_shared::lifecycle::ignored;

use super::super::signals::watch;
use super::super::{ExitReporter, Stderr, block_on};
use super::{CHILD_LIMIT, strings, wait_bounded};

const HELPER: &str = "PO_BROKER_SIGNAL_HELPER";
const READY: &str = "po-broker-signal-helper-ready";
const HELPER_TEST: &str = "cmd::po_broker::tests::signals::signal_helper";
const LINE: &str = "po-broker exit reason=signal generation=generation\n";
const PLAIN: &str = r#"exec "$0" "$@""#;
const IGNORING_SIGINT: &str = r#"trap '' INT; exec "$0" "$@""#;

#[test]
fn signal_helper() {
    if std::env::var_os(HELPER).is_none() {
        return;
    }
    let stderr: Stderr = Arc::new(Mutex::new(io::stderr()));
    let reporter = Arc::new(ExitReporter::new("generation", stderr));
    block_on(async move {
        let _watcher = watch(reporter, || None).expect("signal watch installs");
        println!("{READY}");
        std::future::pending::<()>().await;
    });
}

fn signal(name: Signal) -> i32 {
    name.as_raw()
}

fn dies_by(script: &str, send: &[Signal]) -> (Option<i32>, String) {
    let helper = std::env::current_exe().expect("test binary path");
    let mut args = strings(&["-c", script]);
    args.push(helper.to_string_lossy().into_owned());
    args.extend(strings(&[
        "--exact",
        HELPER_TEST,
        "--nocapture",
        "--test-threads=1",
    ]));
    let mut child = Command::new("/bin/sh")
        .args(&args)
        .env(HELPER, "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("helper starts");
    let stdout = child.stdout.take().expect("helper stdout");
    let (ready, became_ready) = mpsc::channel();
    thread::spawn(move || {
        let found = BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
            .any(|line| line.ends_with(READY));
        ready.send(found).ok();
    });
    if became_ready.recv_timeout(CHILD_LIMIT) != Ok(true) {
        child.kill().expect("unready helper is killed");
        panic!("helper never became ready");
    }
    let pid = Pid::from_raw(i32::try_from(child.id()).expect("pid fits")).expect("pid is positive");
    for &sig in send {
        kill_process(pid, sig).expect("signal delivered");
    }
    let status = wait_bounded(&mut child);
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("helper stderr")
        .read_to_string(&mut stderr)
        .expect("stderr read");
    (status.signal(), stderr)
}

#[test]
fn termination_is_recorded_and_reraised() {
    assert_eq!(
        dies_by(PLAIN, &[Signal::TERM]),
        (Some(SIGTERM), LINE.to_owned())
    );
}

#[test]
fn interrupt_is_recorded_and_reraised() {
    if ignored(SIGINT).expect("signal mask readable") {
        return;
    }
    assert_eq!(
        dies_by(PLAIN, &[Signal::INT]),
        (Some(SIGINT), LINE.to_owned())
    );
}

#[test]
fn inherited_ignored_interrupt_stays_ignored() {
    let outcome = dies_by(IGNORING_SIGINT, &[Signal::INT, Signal::TERM]);
    assert_eq!(outcome, (Some(signal(Signal::TERM)), LINE.to_owned()));
}
