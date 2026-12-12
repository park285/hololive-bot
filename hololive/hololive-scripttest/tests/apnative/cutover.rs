use std::fs::{self, File};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use hololive_scripttest::{
    Cmd, Harness, executable, exists, fails, path, perm, read, succeeds, write,
};
use rustix::process::{Pid, Signal, getpgid, kill_process, kill_process_group};

use super::cutover_fixture::{
    CUTOVER_FAILED_DATABASE_PROOF, CUTOVER_RUN_PREFIX, CUTOVER_RUN_STUBS, CUTOVER_RUN_VARS,
    CUTOVER_SYSTEMCTL_FAKE,
};

const CUTOVER_CANDIDATE_ENV: &str = "POSTGRES_HOST=100.100.1.8\nPOSTGRES_PORT=5433\n";

const CUTOVER_RESTART_ACTION: &str =
    r#"native_cutover_run restart sudo -n systemctl restart "$unit"; touch "$CASE/activated""#;

pub const NORMAL_MODE: &str = "normal";
const CHILD_TARGET: &str = "child";
const FAILING_ACTION: &str = "false";

const GUARD_SUDO: &str = r#"sudo() { shift; "$@"; }; . "$1"; "#;

pub struct CutoverEnv {
    pub helper: PathBuf,
    pub endpoint_libs: String,
    pub functions: String,
    pub log_check: String,
    gate: String,
    pub origin_dispatch: String,
    pub slot_preamble: String,
}

pub fn source_line(rel: &str) -> String {
    format!(". \"{}\"\n", path(rel).display())
}

fn source_between(source: &str, start: &str, end: &str) -> String {
    let i = source
        .find(start)
        .unwrap_or_else(|| panic!("extraction anchor {start:?} missing"));
    let j = source[i..]
        .find(end)
        .unwrap_or_else(|| panic!("extraction anchor {end:?} missing"));
    source[i..i + j].to_owned()
}

impl CutoverEnv {
    pub fn new(h: &Harness) -> Self {
        let r = h.bash(&Cmd::new(
            r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/collector-slots.sh"; collector_slot_preamble a"#,
        ));
        succeeds("collector slot preamble", &r);
        let preamble = r.stdout;
        let helper = h.temp_dir().join("slot-cutover.sh");
        write(
            &helper,
            [
                preamble.as_str(),
                &format!("slot_root=\"{}\"\n", h.temp_dir().display()),
                &source_line("scripts/deploy/lib/ap-host-native-cutover.sh"),
            ]
            .concat(),
        );
        let endpoint_libs: String = [
            "compose-env.sh",
            "postgres-endpoint.sh",
            "ap-host-native-rollback-check.sh",
        ]
        .iter()
        .map(|name| source_line(&format!("scripts/deploy/lib/{name}")))
        .collect();
        let source = read(path("scripts/deploy/lib/ap-host-native-remote-apply.sh"));
        Self {
            helper,
            endpoint_libs: [preamble.as_str(), &endpoint_libs].concat(),
            functions: source_between(
                &source,
                "native_same_window_origin()",
                "\narm_native_cutover_restore\n",
            ),
            log_check: source_line("scripts/deploy/lib/ap-host-native-window.sh"),
            gate: source_between(
                &source,
                "native_pool_check_pending=true\n",
                "\nsudo -n systemd-analyze verify \"$unit_file\"\n",
            ),
            origin_dispatch: source_between(
                &source,
                "native_same_window_baseline()",
                "\nnormalize_runtime_payload_permissions()",
            ),
            slot_preamble: preamble,
        }
    }

    fn helper_source(&self) -> String {
        format!(". \"{}\"\n", self.helper.display())
    }
}

pub fn in_parallel<T: Sync>(cases: &[T], check: impl Fn(&T) + Sync) {
    std::thread::scope(|scope| {
        for case in cases {
            let check = &check;
            scope.spawn(move || check(case));
        }
    });
}

#[track_caller]
fn read_int(path: &Path) -> i32 {
    read(path)
        .trim()
        .parse()
        .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

pub fn resolves_to(link: &Path, want: &Path) -> bool {
    let Ok(got) = fs::canonicalize(link) else {
        return false;
    };
    let want = fs::canonicalize(want).unwrap_or_else(|e| panic!("resolve {}: {e}", want.display()));
    got == want
}

fn raw_pid(pid: i32) -> Pid {
    Pid::from_raw(pid).unwrap_or_else(|| panic!("process id {pid} is not positive"))
}

fn signal(pid: i32, signo: Signal) {
    kill_process(raw_pid(pid), signo).unwrap_or_else(|e| panic!("signal {pid}: {e}"));
}

fn signal_group(pgid: i32, signo: Signal) {
    kill_process_group(raw_pid(pgid), signo).unwrap_or_else(|e| panic!("signal group {pgid}: {e}"));
}

fn track(h: &Harness, pid: i32) {
    h.track_group(u32::try_from(pid).expect("process id is positive"));
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or_else(|| {
        -status
            .signal()
            .expect("a fixture without an exit code was signaled")
    })
}

struct FixtureProc {
    child: Child,
    dir: PathBuf,
}

impl FixtureProc {
    fn pid(&self) -> i32 {
        i32::try_from(self.child.id()).expect("process id fits in i32")
    }

    fn finished(&mut self) -> Option<std::process::ExitStatus> {
        self.child.try_wait().expect("poll fixture")
    }

    fn await_ready(&mut self, path: &Path, ready: impl Fn() -> bool) {
        let name = path.file_name().unwrap_or_default().display().to_string();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready() {
            if let Some(status) = self.finished() {
                assert!(
                    ready(),
                    "fixture exited before {name}: {status}: {}",
                    read(self.dir.join("err"))
                );
                return;
            }
            assert!(Instant::now() < deadline, "fixture did not reach {name}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn await_file(&mut self, path: &Path) {
        self.await_ready(path, || exists(path));
    }

    fn await_worker(&mut self, path: &Path) -> i32 {
        let parse = || {
            fs::read_to_string(path)
                .ok()
                .and_then(|text| text.trim().parse::<i32>().ok())
        };
        self.await_ready(path, || parse().is_some());
        parse().unwrap_or_else(|| panic!("parse {}", path.display()))
    }

    fn status(&mut self) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(status) = self.finished() {
                return exit_code(status);
            }
            assert!(
                Instant::now() < deadline,
                "fixture did not finish within 60s"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[derive(Clone, Copy)]
struct SignalCase<'a> {
    name: &'a str,
    action: &'a str,
    target: &'a str,
    mode: &'a str,
    signo: Option<Signal>,
}

const UNTARGETED: SignalCase<'static> = SignalCase {
    name: "",
    action: "",
    target: "",
    mode: "",
    signo: None,
};

fn signal_phase(target: &str) -> &'static str {
    match target {
        "" => "",
        t if t.starts_with("restore") => "restore",
        _ => "restart",
    }
}

fn create_output(path: &Path) -> File {
    File::create(path).unwrap_or_else(|e| panic!("create {}: {e}", path.display()))
}

impl CutoverEnv {
    fn write_signal_fixture(&self, dir: &Path, action: &str) -> PathBuf {
        write(dir.join("new/collector-host.env"), CUTOVER_CANDIDATE_ENV);
        write(
            dir.join("old/rollback-contract/collector-host.env"),
            CUTOVER_CANDIDATE_ENV,
        );
        executable(
            dir.join("bin/systemctl"),
            CUTOVER_SYSTEMCTL_FAKE
                .strip_prefix("#!/usr/bin/env bash\n")
                .unwrap_or(CUTOVER_SYSTEMCTL_FAKE),
        );
        let script = dir.join("run.sh");
        write(
            &script,
            [
                CUTOVER_RUN_PREFIX,
                &self.helper_source(),
                &self.endpoint_libs,
                CUTOVER_RUN_VARS,
                &self.functions,
                CUTOVER_RUN_STUBS,
                action,
                "\n",
            ]
            .concat(),
        );
        script
    }

    fn run_signal_case(&self, h: &Harness, c: &SignalCase<'_>) -> (PathBuf, i32) {
        let dir = h.temp_dir().join(c.name);
        let script = self.write_signal_fixture(&dir, c.action);
        let mode = if c.mode.is_empty() {
            NORMAL_MODE
        } else {
            c.mode
        };
        let search_path = format!(
            "{}:{}",
            dir.join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let child = Command::new("bash")
            .arg(&script)
            .env("CASE", &dir)
            .env("MODE", mode)
            .env("SIGNAL_PHASE", signal_phase(c.target))
            .env("PATH", search_path)
            .stdin(Stdio::null())
            .stdout(create_output(&dir.join("out")))
            .stderr(create_output(&dir.join("err")))
            .process_group(0)
            .spawn()
            .expect("start fixture");
        h.track_group(child.id());
        let mut p = FixtureProc {
            child,
            dir: dir.clone(),
        };
        if !c.target.is_empty() {
            deliver(h, &mut p, c);
        }
        (dir, p.status())
    }

    fn require_still_blocked(&self, h: &Harness, dir: &Path) {
        let r = h.bash(
            &Cmd::new(
                [
                    GUARD_SUDO,
                    r#"native_recovery_dir="$2"; native_recovery_require_clear"#,
                ]
                .concat(),
            )
            .arg(&self.helper)
            .arg(dir.join("recovery")),
        );
        fails("a retained recovery guard must block another apply", &r);
    }
}

fn signal_worker_group(h: &Harness, p: &mut FixtureProc, signo: Signal) {
    let worker = p.await_worker(&p.dir.join("recovery/worker-pid"));
    track(h, worker);
    let command_pid = p.dir.join("command.pid");
    if exists(&command_pid)
        && let Ok(pgid) = getpgid(Some(raw_pid(read_int(&command_pid))))
    {
        assert_eq!(
            pgid.as_raw_pid(),
            worker,
            "restart command runs in group {pgid:?}, want worker group {worker}"
        );
    }
    signal_group(worker, signo);
    signal(p.pid(), signo);
}

fn deliver(h: &Harness, p: &mut FixtureProc, c: &SignalCase<'_>) {
    let signo = c.signo.expect("a targeted case names its signal");
    let marker = if c.target.starts_with("restore") {
        "restoring"
    } else {
        "entered"
    };
    p.await_file(&p.dir.join(marker));
    match c.target {
        t if t.ends_with("group") => signal_worker_group(h, p, signo),
        "worker" => {
            let worker = p.await_worker(&p.dir.join("recovery/worker-pid"));
            track(h, worker);
            signal(worker, signo);
        }
        CHILD_TARGET => signal(read_int(&p.dir.join("command.pid")), signo),
        _ => signal(p.pid(), signo),
    }
    write(p.dir.join("signal-delivered"), "");
}

fn enable_now_count(dir: &Path) -> usize {
    read(dir.join("calls")).matches("enable --now ").count()
}

#[test]
fn owner_signals_restore_the_recorded_runtime_once() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    in_parallel(
        &[(Signal::HUP, 129), (Signal::INT, 130), (Signal::TERM, 143)],
        |&(signo, want)| {
            let (dir, status) = e.run_signal_case(
                &h,
                &SignalCase {
                    name: "owner",
                    action: CUTOVER_RESTART_ACTION,
                    target: "owner",
                    signo: Some(signo),
                    ..UNTARGETED
                },
            );
            assert!(
                status == want && exists(dir.join("completed")) && exists(dir.join("restored")),
                "{want}: status={status}, want {want} with a completed restart and a restore: {}",
                read(dir.join("err"))
            );
            assert!(
                !exists(dir.join("activated"))
                    && !exists(dir.join("recovery"))
                    && enable_now_count(&dir) == 1,
                "{want}: an owner signal must restore once, release the guard and never activate"
            );
        },
    );
}

#[test]
fn child_or_worker_signals_leave_the_outcome_unknown() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    in_parallel(
        &[
            (CHILD_TARGET, Signal::TERM, 143),
            (CHILD_TARGET, Signal::INT, 130),
            (CHILD_TARGET, Signal::HUP, 129),
            ("group", Signal::INT, 130),
            ("worker", Signal::KILL, 137),
        ],
        |&(target, signo, want)| {
            let (dir, status) = e.run_signal_case(
                &h,
                &SignalCase {
                    name: target,
                    action: CUTOVER_RESTART_ACTION,
                    target,
                    signo: Some(signo),
                    ..UNTARGETED
                },
            );
            let case = format!("{target}-{want}");
            assert_eq!(status, want, "{case}: {}", read(dir.join("err")));
            assert!(
                !exists(dir.join("restored")) && !exists(dir.join("activated")),
                "{case}: an interrupted worker must neither restore nor activate"
            );
            assert!(
                read(dir.join("err")).contains("outcome_unknown")
                    && perm(dir.join("recovery")) & 0o777 == 0o700,
                "{case}: an interrupted worker must keep a private recovery guard with outcome_unknown"
            );
            e.require_still_blocked(&h, &dir);
        },
    );
}

struct RestoreCase {
    case: SignalCase<'static>,
    status: i32,
    recovery: bool,
    restore: bool,
    message: &'static str,
}

const RESTORE_CASES: [RestoreCase; 6] = [
    RestoreCase {
        case: SignalCase {
            name: "known-failure",
            action: r#"native_cutover_run failed bash -c "exit 7""#,
            ..UNTARGETED
        },
        status: 7,
        recovery: false,
        restore: true,
        message: "",
    },
    RestoreCase {
        case: SignalCase {
            name: "restore-owner",
            action: FAILING_ACTION,
            target: "restore-owner",
            signo: Some(Signal::TERM),
            ..UNTARGETED
        },
        status: 143,
        recovery: false,
        restore: true,
        message: "",
    },
    RestoreCase {
        case: SignalCase {
            name: "restore-failure-signal",
            action: FAILING_ACTION,
            target: "restore-owner",
            signo: Some(Signal::TERM),
            mode: "restore_failure",
        },
        status: 143,
        recovery: true,
        restore: false,
        message: "could not be restored",
    },
    RestoreCase {
        case: SignalCase {
            name: "restore-prelaunch-signal",
            action: FAILING_ACTION,
            mode: "restore_prelaunch",
            ..UNTARGETED
        },
        status: 143,
        recovery: true,
        restore: false,
        message: "could not be restored",
    },
    RestoreCase {
        case: SignalCase {
            name: "restore-release-failure",
            action: FAILING_ACTION,
            target: "restore-owner",
            signo: Some(Signal::TERM),
            mode: "release_failure",
        },
        status: 143,
        recovery: true,
        restore: true,
        message: "could not be released",
    },
    RestoreCase {
        case: SignalCase {
            name: "restore-group",
            action: FAILING_ACTION,
            target: "restore-group",
            signo: Some(Signal::TERM),
            mode: "",
        },
        status: 143,
        recovery: true,
        restore: false,
        message: "outcome_unknown",
    },
];

fn check_restore_phase(h: &Harness, e: &CutoverEnv, c: &RestoreCase) {
    let name = c.case.name;
    let (dir, status) = e.run_signal_case(h, &c.case);
    let stderr = read(dir.join("err"));
    let recovery = exists(dir.join("recovery"));
    let restored = exists(dir.join("restored"));
    assert!(
        status == c.status && recovery == c.recovery && restored == c.restore,
        "{name}: status={status} recovery={recovery} restored={restored}, want {} {} {}: {stderr}",
        c.status,
        c.recovery,
        c.restore
    );
    assert!(
        stderr.contains(c.message),
        "{name}: stderr lacks {:?}: {stderr}",
        c.message
    );
    assert!(
        c.case.target.is_empty() || enable_now_count(&dir) == 1,
        "{name}: restoration must start exactly once"
    );
}

#[test]
fn restore_phase_outcomes() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    in_parallel(&RESTORE_CASES, |c| check_restore_phase(&h, &e, c));
}

#[test]
fn guard_write_or_read_failure_leaves_the_outcome_unknown() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    in_parallel(
        &[("write_failure", 9), ("read_failure", 8)],
        |&(mode, want)| {
            let (dir, status) = e.run_signal_case(
                &h,
                &SignalCase {
                    name: mode,
                    action: CUTOVER_RESTART_ACTION,
                    mode,
                    ..UNTARGETED
                },
            );
            assert!(
                status == want
                    && exists(dir.join("recovery"))
                    && !exists(dir.join("restored"))
                    && !exists(dir.join("activated")),
                "{mode}: status={status}, want {want} with the guard retained and nothing restored"
            );
            assert!(
                read(dir.join("err")).contains("outcome_unknown"),
                "{mode}: a guard I/O failure must report outcome_unknown"
            );
            let terminal = dir.join("recovery/terminal");
            assert!(
                !exists(&terminal) || perm(&terminal) & 0o777 == 0o600,
                "{mode}: the terminal receipt must stay private"
            );
        },
    );
}

#[test]
fn stalled_owner_keeps_the_guard() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    let (dir, status) = e.run_signal_case(
        &h,
        &SignalCase {
            name: "stalled-owner",
            action: CUTOVER_RESTART_ACTION,
            target: "owner",
            mode: "stalled",
            signo: Some(Signal::TERM),
        },
    );
    track(&h, read_int(&dir.join("recovery/worker-pid")));
    assert!(
        status == 143
            && exists(dir.join("recovery"))
            && !exists(dir.join("restored"))
            && !exists(dir.join("activated")),
        "status={status}: a stalled worker must keep the guard without restore or activation"
    );
}

#[test]
fn failed_database_proof_never_restarts_anything() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    let action = [CUTOVER_FAILED_DATABASE_PROOF, &e.gate].concat();
    let (dir, status) = e.run_signal_case(
        &h,
        &SignalCase {
            name: "failed-database-proof",
            action: &action,
            ..UNTARGETED
        },
    );
    assert!(
        status == 7 && exists(dir.join("recovery")),
        "status={status}: a failed endpoint proof must keep the guard"
    );

    let calls = read(dir.join("calls"));
    let calls: Vec<&str> = calls.lines().collect();
    for line in &calls {
        assert!(
            !["enable ", "restart ", "start ", "po_restore_previous"]
                .iter()
                .any(|prefix| line.starts_with(prefix)),
            "a failed endpoint proof must not change units: {line:?}"
        );
    }
    let probes = calls.iter().filter(|line| **line == "probe").count();
    assert_eq!(probes, 1, "endpoint probe ran {probes} times, want 1");
}

fn require_clear_guard(h: &Harness, e: &CutoverEnv, occupied: bool) {
    let dir = h.temp_dir();
    if occupied {
        write(dir.join("recovery/.keep"), "");
    }
    let r = h.bash(
        &Cmd::new(
            [
                GUARD_SUDO,
                r#"native_recovery_dir="$2/recovery"; native_recovery_require_clear && touch "$2/changed""#,
            ]
            .concat(),
        )
        .arg(&e.helper)
        .arg(&dir),
    );
    assert!(
        (r.exit_code != 0) == occupied && exists(dir.join("changed")) != occupied,
        "occupied={occupied}: {r}"
    );
}

fn require_guard_survives_release(h: &Harness, e: &CutoverEnv, kind: &str, mutate: &str) {
    let action = if kind == CHILD_TARGET {
        "(native_cutover_release_guard)"
    } else {
        "native_cutover_release_guard"
    };
    let guard = h.temp_dir().join("recovery");
    let script = [
        GUARD_SUDO,
        r#"native_recovery_dir="$2"; native_cutover_claim first; "#,
        mutate,
        "; ",
        action,
    ]
    .concat();
    let r = h.bash(&Cmd::new(script).arg(&e.helper).arg(&guard));
    assert!(
        r.exit_code != 0
            && exists(guard.join("claim"))
            && read(guard.join("release")).trim() == "first",
        "{kind}: a guard that is not exclusively ours must survive release: {r}"
    );
}

#[test]
fn recovery_guard_claim_and_release() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    for occupied in [false, true] {
        require_clear_guard(&h, &e, occupied);
    }
    for (kind, mutate) in [
        ("foreign", r#"printf other > "$native_recovery_dir/claim""#),
        ("unknown", r#"touch "$native_recovery_dir/outcome""#),
        ("unexpected", r#"touch "$native_recovery_dir/foreign""#),
        (CHILD_TARGET, ":"),
    ] {
        require_guard_survives_release(&h, &e, kind, mutate);
    }
}

#[test]
fn native_slot_lock_excludes_cleanup_and_does_not_escape_into_the_worker() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    let script = [GUARD_SUDO, r#"
native_cutover_claim release
probe_locked() {
python3 -I -B -c 'import fcntl, os, sys
fd = os.open(sys.argv[1], os.O_RDONLY | os.O_DIRECTORY)
try:
    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
except BlockingIOError:
    sys.exit(0)
sys.exit(1)' "$slot_root"
}
probe_locked
native_cutover_run fd-test bash -c 'test ! -e "/proc/$$/fd/$1"' sh "$native_slot_lock_fd"
probe_locked
native_cutover_release_guard
python3 -I -B -c 'import fcntl, os, sys; fd = os.open(sys.argv[1], os.O_RDONLY | os.O_DIRECTORY); fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)' "$slot_root"
exec {cleaner_fd}<"$slot_root"
python3 -I -B -c 'import fcntl; fcntl.flock(3, fcntl.LOCK_EX | fcntl.LOCK_NB)' 3<&"$cleaner_fd"
if native_cutover_claim release; then exit 1; fi
test ! -e "$native_recovery_dir"
exec {cleaner_fd}<&-
"#].concat();
    let r = h.bash(&Cmd::new(script).arg(&e.helper));
    succeeds("shared native slot lock", &r);
}
