use std::fs::DirBuilder;
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::PathBuf;

use hololive_scripttest::{Cmd, Harness, Output, executable, fails, path, read, succeeds, write};

const FAKE_SYSTEMCTL: &str = r#"#!/usr/bin/env bash
state="$PAUSE_STATE"
printf '%s\n' "$*" >>"$state/calls"
read_or() { if [[ -e "$state/$1" ]]; then cat "$state/$1"; else printf '%s\n' "$2"; fi; }
case "$1" in
  show)
    active="$(read_or active active)"
    case "$3" in
      LoadState) echo loaded ;;
      NeedDaemonReload) echo no ;;
      Job) echo ;;
      ActiveState) echo "$active" ;;
      SubState) if [[ "$active" == active ]]; then echo running; else echo dead; fi ;;
      MainPID) if [[ "$active" == active ]]; then echo 4242; else echo 0; fi ;;
      Result) read_or result success ;;
      NRestarts) read_or restarts 0 ;;
      ActiveEnterTimestamp) read_or entered @1 ;;
      *) exit 1 ;;
    esac
    ;;
  stop)
    echo inactive >"$state/active"
    read_or stop-result success >"$state/result"
    ;;
  start)
    echo active >"$state/active"
    echo "@$(date -u +%s)" >"$state/entered"
    if [[ -e "$state/restarts-after-start" ]]; then echo 1 >"$state/restarts"; fi
    ;;
  *) exit 1 ;;
esac
"#;

const FAKE_SUDO: &str = r#"#!/usr/bin/env bash
[[ "$1" != -n ]] || shift
if [[ "$1" == test ]]; then
  [[ -e "$PAUSE_STATE/recovery" ]]
  exit
fi
exec "$@"
"#;

const FAKE_SSH: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >>"$PAUSE_STATE/ssh"
exec bash -c "${!#}"
"#;

const COPIED_SCRIPTS: [&str; 4] = [
    "scripts/deploy/lib/ap-host.sh",
    "scripts/deploy/lib/collector-slots.sh",
    "scripts/deploy/lib/collector-slots.tsv",
    "scripts/deploy/ap-hosts/osaka.conf",
];

const COLLECTOR_PAUSE: &str = "scripts/deploy/collector-pause.sh";

struct PauseFixture {
    root: PathBuf,
    state: PathBuf,
    bin: PathBuf,
}

impl PauseFixture {
    fn new(h: &Harness) -> Self {
        let tmp = h.temp_dir();
        let f = Self {
            root: tmp.join("repo"),
            state: tmp.join("state"),
            bin: tmp.join("bin"),
        };
        for rel in COPIED_SCRIPTS {
            write(f.root.join(rel), read(path(rel)));
        }
        executable(f.root.join(COLLECTOR_PAUSE), &read(path(COLLECTOR_PAUSE)));
        executable(
            f.root.join("scripts/deploy/ap-completion-check.sh"),
            "#!/usr/bin/env bash\nprintf '%s %s\\n' \"$1\" \"$CHANGE_STARTED_AT\" >\"$PAUSE_STATE/completion\"\n",
        );
        write(tmp.join("KR.key"), "");
        executable(f.bin.join("systemctl"), FAKE_SYSTEMCTL);
        executable(f.bin.join("sudo"), FAKE_SUDO);
        executable(f.bin.join("sleep"), "#!/usr/bin/env bash\nexit 0\n");
        executable(f.bin.join("ssh"), FAKE_SSH);
        DirBuilder::new()
            .recursive(true)
            .mode(0o750)
            .create(&f.state)
            .expect("create pause state dir");
        f
    }

    fn set(&self, name: &str, value: &str) {
        write(self.state.join(name), format!("{value}\n"));
    }

    fn run(&self, h: &Harness, env: &[&str], args: &[&str]) -> Output {
        let key = self
            .root
            .parent()
            .expect("fixture root has a parent")
            .join("KR.key");
        h.bash(
            &Cmd::new(r#"exec "$@""#)
                .arg(self.root.join(COLLECTOR_PAUSE))
                .args(args)
                .bin(&self.bin)
                .env("PAUSE_STATE", &self.state)
                .env("APPROVE_COLLECTOR_PAUSE", "true")
                .env("SSH_KEY", key)
                .envs(env.iter().copied()),
        )
    }

    fn calls(&self) -> String {
        match std::fs::read_to_string(self.state.join("calls")) {
            Ok(calls) => calls,
            Err(err) if err.kind() == ErrorKind::NotFound => String::new(),
            Err(err) => panic!("read calls: {err}"),
        }
    }

    fn stopped(&self, unit: &str) -> bool {
        let want = format!("stop {unit}");
        self.calls().split('\n').any(|line| line == want)
    }
}

#[test]
fn stop_proves_the_collector_stopped_cleanly() {
    let h = Harness::new();
    let f = PauseFixture::new(&h);
    let r = f.run(&h, &[], &["d", "stop"]);
    succeeds("stop d", &r);
    assert!(
        r.stdout
            .contains("[OUTCOME] stopped hololive-collector-d.service")
            && f.stopped("hololive-collector-d.service"),
        "stop did not stop the slot d collector: {r}\n{}",
        f.calls()
    );
}

#[test]
fn stop_refuses_an_inactive_collector() {
    let h = Harness::new();
    let f = PauseFixture::new(&h);
    f.set("active", "inactive");
    fails("stop inactive d", &f.run(&h, &[], &["d", "stop"]));
    assert!(
        !f.stopped("hololive-collector-d.service"),
        "stop touched an inactive collector: {}",
        f.calls()
    );
}

#[test]
fn stop_fails_when_the_collector_exits_uncleanly() {
    let h = Harness::new();
    let f = PauseFixture::new(&h);
    f.set("stop-result", "exit-code");
    let r = f.run(&h, &[], &["d", "stop"]);
    fails("unclean stop of d", &r);
    assert!(
        !r.stdout.contains("[OUTCOME]"),
        "unclean stop reported an outcome: {r}"
    );
}

#[test]
fn start_requires_the_collector_to_stay_up() {
    let h = Harness::new();
    let f = PauseFixture::new(&h);
    f.set("active", "inactive");
    succeeds("start d", &f.run(&h, &[], &["d", "start"]));

    let g = PauseFixture::new(&h);
    g.set("active", "inactive");
    g.set("restarts-after-start", "");
    let r = g.run(&h, &[], &["d", "start"]);
    fails("start d with a restart", &r);
    assert!(
        r.stderr.contains("did not stay running"),
        "restart after start was not reported: {r}"
    );
}

#[test]
fn slot_a_refuses_native_cutover_recovery_state() {
    let h = Harness::new();
    let f = PauseFixture::new(&h);
    f.set("recovery", "");
    fails("stop a under recovery", &f.run(&h, &[], &["a", "stop"]));
    assert!(
        !f.stopped("hololive-collector@collector-a.service"),
        "stop ran under native cutover recovery state: {}",
        f.calls()
    );
}

#[test]
fn slot_a_start_runs_the_completion_check_from_the_start_time() {
    let h = Harness::new();
    let f = PauseFixture::new(&h);
    f.set("active", "inactive");
    succeeds("start a", &f.run(&h, &[], &["a", "start"]));
    let completion = read(f.state.join("completion"));
    let completion = completion.trim();
    assert!(
        completion.starts_with("osaka 20") && completion.ends_with('Z'),
        "completion check did not receive the remote start time: {completion:?}"
    );
}

#[test]
fn slots_b_and_c_require_their_ssh_target() {
    let h = Harness::new();
    let f = PauseFixture::new(&h);
    fails("stop b without target", &f.run(&h, &[], &["b", "stop"]));
    succeeds(
        "stop c with target",
        &f.run(&h, &["PO_C_SSH_TARGET=central"], &["c", "stop"]),
    );
    assert!(
        read(f.state.join("ssh")).contains("central") && f.stopped("hololive-collector-c.service"),
        "slot c did not stop its collector on its SSH target"
    );
}

#[test]
fn pause_requires_approval() {
    let h = Harness::new();
    let f = PauseFixture::new(&h);
    fails(
        "stop without approval",
        &f.run(&h, &["APPROVE_COLLECTOR_PAUSE=false"], &["d", "stop"]),
    );
    assert_eq!(f.calls(), "", "unapproved pause called systemctl");
}
