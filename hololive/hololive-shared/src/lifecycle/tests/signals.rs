#![expect(
    clippy::disallowed_types,
    reason = "signal tests run the test binary as a child process"
)]

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};
use signal_hook::consts::SIGTERM;

use super::super::{Options, run};

const HELPER: &str = "HOLOLIVE_LIFECYCLE_SIGNAL_HELPER";
const HELPER_TEST: &str = "lifecycle::tests::signals::signal_helper";
const HANGING_SHUTDOWN: Duration = Duration::from_secs(30);
const LIMIT: Duration = Duration::from_secs(10);

fn mark(dir: &Path, name: &str) {
    std::fs::write(dir.join(name), b"").expect("marker written");
}

#[test]
fn signal_helper() {
    let Some(dir) = std::env::var_os(HELPER).map(PathBuf::from) else {
        return;
    };
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let (started, signalled) = (dir.clone(), dir);
    let outcome = runtime.block_on(run(Options {
        shutdown_timeout: HANGING_SHUTDOWN,
        start: move |_token, _reporter| mark(&started, "started"),
        on_signal: move |_name| mark(&signalled, "signalled"),
        shutdown: |_deadline| async {
            tokio::time::sleep(HANGING_SHUTDOWN).await;
            Ok(())
        },
    }));
    std::process::exit(i32::from(outcome.is_err()));
}

fn await_marker(dir: &Path, name: &str, child: &mut Child) {
    let deadline = Instant::now() + LIMIT;
    while !dir.join(name).exists() {
        assert!(
            child.try_wait().expect("child status").is_none(),
            "helper exited before {name}"
        );
        assert!(Instant::now() < deadline, "helper never reached {name}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_bounded(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + LIMIT;
    loop {
        if let Some(status) = child.try_wait().expect("child status") {
            return status;
        }
        if Instant::now() >= deadline {
            child.kill().ok();
            panic!("helper still running after the second signal");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_second_termination_during_shutdown_exits_by_that_signal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut child = Command::new(std::env::current_exe().expect("test binary path"))
        .args(["--exact", HELPER_TEST, "--test-threads=1", "-q"])
        .env(HELPER, dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("helper starts");
    let pid = Pid::from_raw(i32::try_from(child.id()).expect("pid fits")).expect("pid is positive");
    await_marker(dir.path(), "started", &mut child);

    kill_process(pid, Signal::TERM).expect("first signal delivered");
    await_marker(dir.path(), "signalled", &mut child);
    kill_process(pid, Signal::TERM).expect("second signal delivered");

    assert_eq!(wait_bounded(&mut child).signal(), Some(SIGTERM));
}
