use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use hololive_scripttest::{Cmd, Harness, Output, exists, read};

use super::cutover::{CutoverEnv, NORMAL_MODE, in_parallel, resolves_to, source_line};
use super::cutover_fixture::{
    CUTOVER_APPLY_ORIGIN, CUTOVER_APPLY_ORIGIN_SCENARIO, CUTOVER_APPLY_STAGE, CUTOVER_ORDINARY,
    CUTOVER_ORDINARY_ORIGIN, CUTOVER_ORDINARY_STOPPED, CUTOVER_WINDOW_SCRIPT,
};

const ISSUER_SOCKET: &str = "issuer.socket";
const ISSUER_SERVICE: &str = "issuer.service";
const COLLECTOR_SERVICE: &str = "collector.service";
const WINDOW_UNITS: [&str; 3] = [ISSUER_SOCKET, ISSUER_SERVICE, COLLECTOR_SERVICE];

const CLOSE_AND_ACCEPT: &str = "\nnative_apply_close_observation\nnative_apply_preflight new\n";

const SOCKET_ACTIVATION: &str = r#"
eval "fixture_$(declare -f po_health_ready)"
po_health_ready() {
  if [[ ! -e "$native_recovery_dir/accepting" && ! -e "failed-$po_socket" && ! -e "down-$po_socket" && -e "down-$po_service" ]]; then
    rm "down-$po_service"
    printf '%032d\n' 301 > "live-$po_service"
  fi
  fixture_po_health_ready "$@"
}
trip_issuer_socket() {
  retire_issuer stop
  touch "failed-$po_socket" "tripped-$po_socket" "down-$po_socket"
}
"#;

const ISSUER_EXITS_UNDER_FENCE_HOOK: &str = r#"
eval "fixture_$(declare -f native_window_commit_policy)"
native_window_commit_policy() {
  trip_issuer_socket
  fixture_native_window_commit_policy "$@"
}
"#;

const ISSUER_EXITS_AFTER_COMMIT_HOOK: &str = r#"
eval "fixture_$(declare -f native_window_barriers)"
native_window_barriers() {
  fixture_native_window_barriers "$@" || return
  if [[ "$1" == finish ]]; then trip_issuer_socket; fi
}
"#;

const ISSUER_EXITS_DURING_FENCE_PROBE_HOOK: &str = r#"
eval "fixture_$(declare -f native_window_probe_units)"
native_window_probe_units() {
  if [[ "${FUNCNAME[1]}" == native_window_fence_probe && -e "$native_recovery_dir/accepting" && ! -e probe-tripped ]]; then
    touch probe-tripped
    trip_issuer_socket
    return 1
  fi
  fixture_native_window_probe_units "$@"
}
"#;

const ISSUER_SKIPPED_BY_EXEC_CONDITION_HOOK: &str = r#"
eval "fixture_$(declare -f native_window_prop)"
native_window_prop() {
  if [[ "$1" == "$po_service" && "$2" == Result && -e "down-$po_service" ]]; then echo exec-condition; return; fi
  fixture_native_window_prop "$@"
}
"#;

const SOCKET_FAILS_WITHOUT_TRIP_HOOK: &str = r#"
eval "fixture_$(declare -f native_window_commit_policy)"
native_window_commit_policy() {
  retire_issuer stop
  touch "failed-$po_socket" "down-$po_socket"
  fixture_native_window_commit_policy "$@"
}
"#;

const SEED_LEGACY_DROP_INS: &str = r#"
mkdir -p "$PWD/legacy-rel1/permanent" "$PWD/legacy-rel2/permanent"
for n in "$po_socket" "$po_service" "$unit"; do
  mkdir -p -m 0755 "$PWD/system/$n.d"
  native_window_barrier_body "$n" permanent > "$PWD/legacy-rel1/permanent/$n.conf"
  ln -sT "$PWD/legacy-rel1/permanent/$n.conf" "$PWD/system/$n.d/90-native-window-11111111-1111-1111-1111-111111111111.conf"
done
native_window_barrier_body "$po_service" permanent > "$PWD/legacy-rel2/permanent/$po_service.conf"
ln -sT "$PWD/legacy-rel2/permanent/$po_service.conf" "$PWD/system/$po_service.d/90-native-window-22222222-2222-2222-2222-222222222222.conf"
"#;

const SEED_EXISTING_PERMANENT: &str = r#"
for n in "$po_socket" "$po_service" "$unit"; do
  mkdir -p -m 0755 "$PWD/system/$n.d"
  native_window_barrier_body "$n" permanent > "$PWD/system/$n.d/90-native-window-permanent.conf"
  chmod 0644 "$PWD/system/$n.d/90-native-window-permanent.conf"
done
"#;

pub fn apply_stage_scenario() -> String {
    [CUTOVER_APPLY_ORIGIN, CUTOVER_APPLY_STAGE].concat()
}

fn ordinary_scenario() -> String {
    [CUTOVER_APPLY_ORIGIN, CUTOVER_ORDINARY].concat()
}

fn ordinary_stopped_scenario() -> String {
    [
        CUTOVER_APPLY_ORIGIN,
        CUTOVER_ORDINARY,
        CUTOVER_ORDINARY_STOPPED,
    ]
    .concat()
}

impl CutoverEnv {
    pub fn window_case(&self, h: &Harness, fault: &str, scenario: &str) -> (PathBuf, Output) {
        let dir = h.temp_dir().join("case");
        let libs: String = [
            "ap-host-native-release-path.sh",
            "ap-host-native-po.sh",
            "ap-host-native-window.sh",
            "ap-collector-readiness.sh",
        ]
        .iter()
        .map(|name| source_line(&format!("scripts/deploy/lib/{name}")))
        .collect();
        DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .unwrap_or_else(|e| panic!("create case: {e}"));
        let script = [
            &format!(". \"{}\"\n", self.helper.display()),
            &libs,
            &self.endpoint_libs,
            &self.functions,
            CUTOVER_WINDOW_SCRIPT,
            scenario,
        ]
        .concat();
        let out = h.bash(
            &Cmd::new(script)
                .args(["W3", "5433", fault])
                .env("CASE", &dir),
        );
        (dir, out)
    }
}

pub fn list_dir(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|entry| {
            entry
                .expect("read dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

fn lines(path: &Path) -> Vec<String> {
    if !exists(path) {
        return Vec::new();
    }
    let text = read(path);
    let trimmed = text.trim();
    trimmed.split('\n').map(str::to_owned).collect()
}

const PERMANENT_DROP_IN: &str = "90-native-window-permanent.conf";
const VAULT_GATE_DROP_IN: &str = "50-iris-vault-gate.conf";

#[track_caller]
pub fn require_permanent_drop_ins(case: &str, dir: &Path) {
    for unit in WINDOW_UNITS {
        let drop_ins = dir.join("system").join(format!("{unit}.d"));
        let entries = list_dir(&drop_ins);
        assert!(
            entries == [PERMANENT_DROP_IN] || entries == [VAULT_GATE_DROP_IN, PERMANENT_DROP_IN],
            "{case}: {unit} drop-ins: {entries:?}"
        );
        let meta = fs::symlink_metadata(drop_ins.join(PERMANENT_DROP_IN))
            .unwrap_or_else(|e| panic!("{case}: stat {unit} drop-in: {e}"));
        assert!(
            meta.file_type().is_file() && meta.permissions().mode() & 0o777 == 0o644,
            "{case}: {unit} permanent drop-in must be a 0644 regular file: {:o}",
            meta.permissions().mode()
        );
    }
}

#[track_caller]
pub fn require_serving_issuer(case: &str, dir: &Path) {
    for unit in [ISSUER_SOCKET, ISSUER_SERVICE] {
        assert!(
            !exists(dir.join(format!("failed-{unit}")))
                && !exists(dir.join(format!("down-{unit}"))),
            "{case}: {unit} must be serving after acceptance"
        );
    }
}

type PreflightCase = (&'static str, &'static str, bool);

const PREFLIGHT_CASES: [PreflightCase; 12] = [
    ("same", "", true),
    ("other-family", "native_release_window=W9", false),
    ("unaccepted", r#"rm "$old_target/accepted-window""#, false),
    ("no-current", r#"rm "$current_link""#, false),
    ("guard", r#"mkdir "$native_recovery_dir""#, false),
    (
        "broken-guard",
        r#"ln -s missing "$native_recovery_dir""#,
        false,
    ),
    ("held-window", r#"mkdir "$old_target/native-window""#, false),
    (
        "copied",
        r#"cp -a "$old_target" "$releases_root/other"; ln -sfn "$releases_root/other" "$current_link""#,
        false,
    ),
    (
        "recreated",
        r#"mv "$old_target" "$releases_root/moved"; cp -a "$releases_root/moved" "$old_target""#,
        false,
    ),
    (
        "copied-file",
        r#"cp -p "$old_target/accepted-window" "$old_target/copy"; mv -T "$old_target/copy" "$old_target/accepted-window""#,
        false,
    ),
    (
        "old-revision",
        r#"echo "$EXPECTED_REVISION" > "$old_target/po-sandbox/revision""#,
        false,
    ),
    (
        "writable",
        r#"chmod 0666 "$old_target/accepted-window""#,
        false,
    ),
];

#[test]
fn apply_preflight_accepts_only_the_recorded_origin() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    let origin_pin = ["old".to_owned(), format!("{}1", "0".repeat(39))];
    in_parallel(&PREFLIGHT_CASES, |&(name, mutation, valid)| {
        let scenario = [
            CUTOVER_APPLY_ORIGIN_SCENARIO,
            mutation,
            "\nnative_apply_preflight\n",
        ]
        .concat();
        let (_, r) = e.window_case(&h, NORMAL_MODE, &scenario);
        assert_eq!(r.exit_code == 0, valid, "{name}: valid={valid}: {r}");
        if valid {
            let fields: Vec<&str> = r.stdout.split_whitespace().collect();
            assert!(
                fields.get(..2) == Some(&[origin_pin[0].as_str(), origin_pin[1].as_str()][..]),
                "{name}: origin pin: {:?}",
                r.stdout
            );
        }
    });
}

const ORIGIN_FAULTS: [&str; 13] = [
    NORMAL_MODE,
    "env",
    "collector",
    "issuer",
    "socket",
    "profile",
    "infra",
    "inputs",
    "used-stage",
    "used-release",
    "drop-dir",
    "prior-guard",
    "need-reload",
];

fn require_origin_guard_untouched(dir: &Path, fault: &str) {
    if fault == "prior-guard" {
        let entries = lines(&dir.join("recovery/claim"));
        assert!(
            entries == ["preserved"] && list_dir(&dir.join("recovery")).len() == 1,
            "{fault}: a prior guard must be left exactly as found"
        );
    } else {
        assert!(
            !exists(dir.join("recovery")),
            "{fault}: origin inspection must not claim a guard"
        );
    }
}

#[test]
fn apply_origin_dispatch_rejects_drift() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    let scenario = [CUTOVER_ORDINARY_ORIGIN, &e.origin_dispatch].concat();
    in_parallel(&ORIGIN_FAULTS, |&fault| {
        let (dir, r) = e.window_case(&h, fault, &scenario);
        assert_eq!(r.exit_code == 0, fault == NORMAL_MODE, "{fault}: {r}");
        assert!(
            fault != "need-reload" || r.stderr.contains("NeedDaemonReload"),
            "{fault}: a pending daemon-reload must be named: {}",
            r.stderr
        );
        require_origin_guard_untouched(&dir, fault);
        assert!(
            resolves_to(&dir.join("current"), &dir.join("releases/old"))
                && !exists(dir.join("calls")),
            "{fault}: origin inspection must not change the runtime"
        );
    });
}

#[test]
fn apply_refuses_to_stop_without_its_own_guard() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    in_parallel(
        &[
            (
                "replaced",
                r#"rm "$old_target/accepted-window"; mv "$old_target/seed-guard" "$old_target/first-guard"; mv "$native_recovery_dir" "$PWD/claim"; seed_accepted "$native_release_window"; mv "$PWD/claim" "$native_recovery_dir""#,
            ),
            ("guard", r#"echo foreign > "$native_recovery_dir/claim""#),
            ("incomplete", r#"touch "$native_recovery_dir/outcome""#),
        ],
        |&(name, mutation)| {
            let scenario = [
                CUTOVER_APPLY_ORIGIN,
                mutation,
                "\nnative_apply_before_stop\ntouch stopped\n",
            ]
            .concat();
            let (dir, r) = e.window_case(&h, NORMAL_MODE, &scenario);
            assert!(
                r.exit_code != 0 && !exists(dir.join("stopped")),
                "{name}: {r}"
            );
        },
    );
}

fn stop_faults() -> Vec<String> {
    let mut faults = vec!["stop_client_error".to_owned(), "no_drain".to_owned()];
    for name in WINDOW_UNITS {
        for prefix in ["queued-", "query-", "missing-receipt-"] {
            faults.push(format!("{prefix}{name}"));
        }
    }
    faults
}

#[test]
fn same_window_stop_failures_leave_the_origin_in_place() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    let scenario = ordinary_scenario();
    in_parallel(&stop_faults(), |fault| {
        let (dir, r) = e.window_case(&h, fault, &scenario);
        assert!(
            r.exit_code != 0 && read(dir.join("recovery/outcome")) == "outcome_unknown\n",
            "{fault}: {r}"
        );
        assert!(
            read(dir.join("recovery/step")) == "stop\n" && !exists(dir.join("starts")),
            "{fault}: a failed stop must not start anything"
        );
        assert!(
            resolves_to(&dir.join("current"), &dir.join("releases/old"))
                && !exists(dir.join("previous"))
                && !exists(dir.join("releases/new/native-observation/original-stops")),
            "{fault}: a failed stop must leave the origin and its pointers untouched"
        );
    });
}

struct RestoreStartCase {
    name: &'static str,
    mutation: &'static str,
    fault: &'static str,
    starts: &'static [&'static str],
}

const RESTORE_START_CASES: [RestoreStartCase; 7] = [
    RestoreStartCase {
        name: "verified",
        mutation: "",
        fault: NORMAL_MODE,
        starts: &WINDOW_UNITS,
    },
    RestoreStartCase {
        name: "failed-first-restore-start",
        mutation: "",
        fault: "restore_lost",
        starts: &[ISSUER_SOCKET],
    },
    RestoreStartCase {
        name: "post-stop-job",
        mutation: "touch job-pending",
        fault: NORMAL_MODE,
        starts: &[],
    },
    RestoreStartCase {
        name: "replaced-origin",
        mutation: r#"rm "$old_target/accepted-window""#,
        fault: NORMAL_MODE,
        starts: &[],
    },
    RestoreStartCase {
        name: "tampered-stop",
        mutation: r#"echo changed > "$window/$po_service.stopped""#,
        fault: NORMAL_MODE,
        starts: &[],
    },
    RestoreStartCase {
        name: "candidate-request",
        mutation: r#"mkdir "$window/$po_socket.requesting""#,
        fault: NORMAL_MODE,
        starts: &[],
    },
    RestoreStartCase {
        name: "changed-config",
        mutation: r#"echo foreign >> "$host_env""#,
        fault: NORMAL_MODE,
        starts: &[],
    },
];

fn require_refused_restore(dir: &Path, c: &RestoreStartCase) {
    let name = c.name;
    assert_eq!(
        read(dir.join("recovery/outcome")),
        "outcome_unknown\n",
        "{name}: an unverifiable restore must record outcome_unknown"
    );
    assert!(
        !c.starts.is_empty()
            || (read(dir.join("recovery/step")) == "failure\n"
                && resolves_to(&dir.join("current"), &dir.join("releases/new"))),
        "{name}: a refused restore must leave the failed step and candidate pointer as evidence"
    );
}

fn check_restore_start(h: &Harness, e: &CutoverEnv, c: &RestoreStartCase) {
    let name = c.name;
    let scenario = [
        ordinary_stopped_scenario().as_str(),
        c.mutation,
        "\nnative_cutover_run failure bash -c \"exit 7\"\n",
    ]
    .concat();
    let (dir, r) = e.window_case(h, c.fault, &scenario);
    assert_eq!(r.exit_code, 7, "{name}: {r}");
    let got = lines(&dir.join("starts"));
    assert!(
        got == c.starts,
        "{name}: starts={got:?}, want {:?}: {}",
        c.starts,
        r.stderr
    );
    if name != "verified" {
        require_refused_restore(&dir, c);
        return;
    }
    assert!(
        !exists(dir.join("recovery"))
            && resolves_to(&dir.join("current"), &dir.join("releases/old"))
            && read(dir.join("collector-host.env"))
                == read(dir.join("releases/old/collector-host.env")),
        "{name}: a verified restore must return the origin and release the guard"
    );
}

#[test]
fn same_window_restore_starts_only_a_verified_origin() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    in_parallel(&RESTORE_START_CASES, |c| check_restore_start(&h, &e, c));
}

struct AcceptanceCase {
    name: &'static str,
    mutation: &'static [&'static str],
    fault: &'static str,
    accepted: bool,
}

const fn accepts(name: &'static str, mutation: &'static [&'static str]) -> AcceptanceCase {
    AcceptanceCase {
        name,
        mutation,
        fault: NORMAL_MODE,
        accepted: true,
    }
}

const fn rejects_fault(name: &'static str, fault: &'static str) -> AcceptanceCase {
    AcceptanceCase {
        name,
        mutation: &[],
        fault,
        accepted: false,
    }
}

const ACCEPTANCE_CASES: [AcceptanceCase; 21] = [
    accepts(NORMAL_MODE, &[]),
    accepts(
        "collector-vault-gate",
        &[
            r#"mkdir -m 0755 -p "${unit_file%/*}/$unit.d""#,
            r#"; native_window_vault_gate_body "$unit" > "${unit_file%/*}/$unit.d/50-iris-vault-gate.conf""#,
        ],
    ),
    AcceptanceCase {
        name: "collector-foreign-gate",
        mutation: &[
            r#"mkdir -m 0755 -p "${unit_file%/*}/$unit.d""#,
            r#"; native_window_vault_gate_body "$unit" | sed 's/|| exit 255/|| true/' > "${unit_file%/*}/$unit.d/50-iris-vault-gate.conf""#,
        ],
        fault: NORMAL_MODE,
        accepted: false,
    },
    accepts("issuer-rotation", &["retire_issuer rotate"]),
    AcceptanceCase {
        name: "issuer-failed",
        mutation: &["retire_issuer rotate 23"],
        fault: NORMAL_MODE,
        accepted: false,
    },
    accepts(
        "issuer-exits-under-fence",
        &[SOCKET_ACTIVATION, ISSUER_EXITS_UNDER_FENCE_HOOK],
    ),
    accepts(
        "issuer-exits-after-commit",
        &[SOCKET_ACTIVATION, ISSUER_EXITS_AFTER_COMMIT_HOOK],
    ),
    accepts(
        "issuer-exits-during-fence-probe",
        &[SOCKET_ACTIVATION, ISSUER_EXITS_DURING_FENCE_PROBE_HOOK],
    ),
    accepts(
        "issuer-skipped-by-exec-condition",
        &[
            SOCKET_ACTIVATION,
            ISSUER_EXITS_AFTER_COMMIT_HOOK,
            ISSUER_SKIPPED_BY_EXEC_CONDITION_HOOK,
        ],
    ),
    AcceptanceCase {
        name: "socket-failed-without-trip",
        mutation: &[SOCKET_ACTIVATION, SOCKET_FAILS_WITHOUT_TRIP_HOOK],
        fault: NORMAL_MODE,
        accepted: false,
    },
    AcceptanceCase {
        name: "permit-expired",
        mutation: &[r#"rmdir "$(native_window_permit rotation)""#],
        fault: NORMAL_MODE,
        accepted: false,
    },
    AcceptanceCase {
        name: "unobserved",
        mutation: &[r#"rm "$window/await-observation""#],
        fault: NORMAL_MODE,
        accepted: false,
    },
    AcceptanceCase {
        name: "foreign-nonce",
        mutation: &[r#"window_nonce=$(printf "%036d" 7)"#],
        fault: NORMAL_MODE,
        accepted: false,
    },
    AcceptanceCase {
        name: "new-release-old-nonce",
        mutation: &[
            r#"release_id=other; release_dir="$releases_root/other"; cp -a "$releases_root/new" "$release_dir"; ln -sfn "$release_dir" "$current_link"; window="$release_dir/native-observation""#,
        ],
        fault: NORMAL_MODE,
        accepted: false,
    },
    AcceptanceCase {
        name: "different-generation",
        mutation: &[r#"printf "%032d\n" 11 > "live-$po_socket""#],
        fault: NORMAL_MODE,
        accepted: false,
    },
    AcceptanceCase {
        name: "other-family",
        mutation: &["native_release_window=W9"],
        fault: NORMAL_MODE,
        accepted: false,
    },
    AcceptanceCase {
        name: "missing-start",
        mutation: &[r#"rm "$window/$unit.started""#],
        fault: NORMAL_MODE,
        accepted: false,
    },
    rejects_fault("missing-journal", "nojournal"),
    rejects_fault("issuer-load-failure", "load_failure"),
    rejects_fault("competing-start", "competing_start"),
    rejects_fault("foreign-start", "foreign_start"),
];

fn require_load_failure_left_units_down(case: &str, dir: &Path) {
    assert!(
        !exists(dir.join("releases/new/native-observation/issuer.socket.requesting")),
        "{case}: a load failure must not leave a start request"
    );
    for unit in WINDOW_UNITS {
        assert!(
            exists(dir.join(format!("down-{unit}"))),
            "{case}: {unit} must be down after a load failure"
        );
    }
}

fn check_acceptance(h: &Harness, e: &CutoverEnv, c: &AcceptanceCase) {
    let name = c.name;
    let scenario = [
        apply_stage_scenario(),
        c.mutation.concat(),
        CLOSE_AND_ACCEPT.to_owned(),
    ]
    .concat();
    let (dir, r) = e.window_case(h, c.fault, &scenario);
    assert_eq!(
        r.exit_code == 0,
        c.accepted,
        "{name}: accepted={}: {r}",
        c.accepted
    );
    assert!(
        exists(dir.join("current/accepted-window")) == c.accepted
            && exists(dir.join("recovery")) != c.accepted,
        "{name}: only an accepted candidate may carry the marker, and only it releases the guard"
    );
    if c.accepted {
        require_permanent_drop_ins(name, &dir);
        require_serving_issuer(name, &dir);
    }
    if c.fault == "load_failure" {
        require_load_failure_left_units_down(name, &dir);
    }
}

#[test]
fn apply_acceptance_requires_the_observed_candidate() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    in_parallel(&ACCEPTANCE_CASES, |c| check_acceptance(&h, &e, c));
}

#[test]
fn apply_acceptance_leaves_only_the_permanent_drop_in() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    in_parallel(
        &[
            ("consolidates-legacy-symlinks", SEED_LEGACY_DROP_INS),
            ("redeploy-is-idempotent", SEED_EXISTING_PERMANENT),
        ],
        |&(name, seed)| {
            let scenario = [seed, &apply_stage_scenario(), CLOSE_AND_ACCEPT].concat();
            let (dir, r) = e.window_case(&h, NORMAL_MODE, &scenario);
            assert_eq!(r.exit_code, 0, "{name}: {r}");
            require_permanent_drop_ins(name, &dir);
        },
    );
}
