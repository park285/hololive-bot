use std::fs;
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use hololive_scripttest::{Cmd, Harness, Output, read, succeeds};

use super::central::{
    CHANGE, PRIMARY_HOST, Slots, between, load, named_functions, require, run, slot_field,
    slot_preamble,
};
use super::fixture::CENTRAL_SETUP;
use super::staged_cli::lines;

pub const SC_SUCCESS: &str = "success";
pub const SC_SUBSTITUTION: &str = "substitution_failure";
pub const SC_ACTIVATION: &str = "activation_failure";
pub const SC_CANDIDATE_CHECK: &str = "candidate_check_failure";
pub const SC_DATABASE_QUERY: &str = "database_query_failure";
pub const SC_ROLLBACK_CROSS: &str = "rollback_cross";
pub const SC_FOREIGN_GUARD: &str = "foreign_guard";
pub const SC_COLLECTED143: &str = "collected_143";
pub const SC_ERROR_LOG_SEAL: &str = "error_log_seal_failure";
pub const SC_OTHER_INVOCATION: &str = "other_invocation";
pub const SC_ERROR_LOG: &str = "error_log";
pub const SC_FOREIGN_HOLD: &str = "foreign_hold";
pub const SC_UNIT_NOT_STAGED: &str = "unit_not_staged";
pub const OP_ROLLBACK: &str = "rollback";
pub const ST_OLD: &str = "old";
pub const ST_NEW: &str = "new";
pub const ST_TRUE: &str = "true";
pub const ST_FALSE: &str = "false";
pub const HELD_START: &str = "systemctl --show-transaction start ";
pub const GUARDED_HOLD: &str = "guarded-stop-v1\n";
pub const UNCONFIRMED: &str = "[OUTCOME] unconfirmed:";
pub const OTHER_POOLER: &str = "other-pooler";

const MUTATIONS: [&str; 13] = [
    "podman tag ",
    "podman load ",
    "podman image rm ",
    "systemctl restart ",
    "systemctl --show-transaction start ",
    "systemctl stop ",
    "mask link ",
    "guard arm ",
    "guard seal ",
    "guard undo-unmask ",
    "systemctl unmask ",
    "systemctl daemon-reload",
    "pair activate ",
];

#[derive(Clone, Copy, Default)]
pub struct CentralExpect {
    pub status: i32,
    pub restored: bool,
}

type CentralCase = (i32, bool, &'static str);

const CENTRAL_CASES: [CentralCase; 36] = [
    (0, false, "success"),
    (0, false, "absent_success"),
    (1, true, "substitution_failure"),
    (5, true, "deploy_logs_collector"),
    (1, true, "deploy_error_log"),
    (2, true, "deploy_grep_failure"),
    (143, true, "signal_TERM"),
    (129, true, "signal_HUP"),
    (137, false, "client_lost_pending"),
    (1, false, "manager_probe_failure"),
    (1, false, "restore_failure"),
    (7, false, "activation_failure"),
    (7, false, "candidate_check_failure"),
    (7, false, "absent_candidate_check_failure"),
    (1, false, "missing_receipt"),
    (1, false, "collector_stopped"),
    (1, false, "inventory_failure"),
    (0, true, "rollback"),
    (0, false, "check_success"),
    (1, false, "check_error_log"),
    (0, false, "transition_success"),
    (1, false, "transition_error_log"),
    (1, false, "check_wrong_profile"),
    (1, false, "database_query_failure"),
    (1, false, "check_wrong_instance"),
    (1, false, "check_waiting_handoff"),
    (1, false, "rollback_masked_endpoint"),
    (1, false, "rollback_missing_endpoint"),
    (1, false, "transition_wrong_endpoint"),
    (1, false, "rollback_cross"),
    (1, false, "capacity_exhausted"),
    (1, false, "rollback_capacity_exhausted"),
    (1, false, "unadmitted_deploy"),
    (1, false, "foreign_card_pair"),
    (1, false, "rollback_stale"),
    (1, false, SC_UNIT_NOT_STAGED),
];

const B_CENTRAL_CASES: [&str; 17] = [
    "success",
    "rollback",
    "check_success",
    "check_wrong_profile",
    "database_query_failure",
    "transition_success",
    "check_wrong_instance",
    "check_waiting_handoff",
    "unadmitted_deploy",
    "foreign_card_pair",
    "rollback_stale",
    "transition_error_log",
    "transition_wrong_endpoint",
    "rollback_cross",
    "rollback_masked_endpoint",
    "rollback_missing_endpoint",
    SC_UNIT_NOT_STAGED,
];

pub const RECOVERY_CASES: [&str; 17] = [
    "receipt_signal",
    "receipt_signal_changed",
    "unmask_reload",
    "unmask_reload_old_cid",
    "client_unknown",
    "foreign_named_cid",
    "late_notify_client",
    "capture_inv_changed",
    "capture_cid_changed",
    "capture_restarted",
    "error_log_replaced",
    "peer_probe_failure",
    "error_log_guard_failure",
    "error_log_evidence_failure",
    "signal_INT",
    "signal_HUP",
    "signal_group_TERM",
];

const MAINTENANCE_CASES: [&str; 72] = [
    "success",
    "reboot",
    "mask_failure",
    "stop_failure",
    "activation_failure",
    "collector_143",
    "guard_failure",
    "guard_check_failure",
    "foreign_guard",
    "stop_control_pid",
    "blank_receipt",
    "collected_143",
    "died_duplicate",
    "died_other_cid",
    "died_stale",
    "stop_terminal_invocation",
    "stop_leftover_id",
    "signal_TERM",
    "error_log_seal_failure",
    "rollback_issuer_failure",
    "arm_collector_profile",
    "other_exit",
    "other_invocation",
    "leftover_container",
    "inventory_unavailable",
    "load_collector_replaced",
    "load_collector_restarted",
    "load_issuer_invocation",
    "load_issuer_image",
    "load_issuer_restarted",
    "load_issuer_unhealthy",
    "load_issuer_socket",
    "stop_other_invocation",
    "stop_missing_job",
    "stop_stale_job",
    "stop_peer_restarted",
    "mask_race",
    "mask_replaced",
    "missing_stop_receipt",
    "database_query_failure",
    "rollback_image",
    "rollback_profile",
    "rollback_unhealthy",
    "candidate_check_failure",
    "substitution_failure",
    "error_log",
    "unmask_failure",
    "source_changed",
    "identity_changed",
    "inputs_changed",
    "foreign_hold",
    "lock_busy",
    "operator_mask",
    "incomplete_hold",
    "candidate_unit_changed",
    "candidate_profile_changed",
    "wrong_endpoint",
    "installed_unit_changed",
    "helper_changed",
    "migration_changed",
    "source_manifest_changed",
    "candidate_image_overlay_changed",
    "candidate_endpoint_overlay_changed",
    "rollback_cross",
    "rollback_coordinated",
    "capacity_exhausted",
    "previous_candidate",
    "origin_receipt_changed",
    "copied_hold_receipt",
    "lost_seal",
    "seal_changed",
    "rollback_replaced",
];

const STAGED_SCENARIOS: [&str; 27] = [
    "success",
    "already_loaded",
    "error_log",
    "missing_start_record",
    "archive_drift",
    "partial_transport",
    "origin_stale",
    "unsafe_stage",
    "changed_seal",
    "absent_hold",
    "foreign_hold",
    "missing_seal",
    "other_owner",
    "other_invocation",
    "other_cid",
    "old_start_cid",
    "candidate_check_failure",
    "database_query_failure",
    "profile_drift",
    "wrong_window",
    "wrong_boot",
    "wrong_tool",
    "expire_after_stop",
    "expire_after_unmask",
    "expire_after_issuer",
    "expired_late_notify_client",
    "running_other_endpoint_origin",
];

fn matrix_runs() -> Vec<(&'static str, String)> {
    let mut runs: Vec<(&'static str, String)> = CENTRAL_CASES
        .iter()
        .filter(|c| c.2 != SC_UNIT_NOT_STAGED)
        .map(|c| ("c", c.2.to_owned()))
        .collect();
    runs.extend(B_CENTRAL_CASES.iter().map(|name| ("b", (*name).to_owned())));
    for slot in ["c", "b"] {
        runs.extend(
            MAINTENANCE_CASES
                .iter()
                .chain(&RECOVERY_CASES)
                .filter(|name| {
                    (slot == "c" || !name.starts_with("capacity_"))
                        && (slot == "b" || **name != "installed_unit_changed")
                })
                .map(|name| (slot, format!("maintenance_{name}"))),
        );
    }
    runs.extend(
        STAGED_SCENARIOS
            .iter()
            .map(|name| ("b", format!("staged_{name}"))),
    );
    runs
}

fn expect_for(name: &str) -> CentralExpect {
    CENTRAL_CASES
        .iter()
        .find(|c| c.2 == name)
        .map_or_else(CentralExpect::default, |c| CentralExpect {
            status: c.0,
            restored: c.1,
        })
}

pub struct MatrixEnv {
    pub setup: String,
    pub functions: String,
    pub config: String,
    pub main: String,
    pub source_gate: String,
    preambles: [String; 2],
    pub slots: &'static Slots,
}

impl MatrixEnv {
    fn new(h: &Harness) -> Self {
        let s = load();
        let functions: Vec<&str> = named_functions(&s.central)
            .into_iter()
            .filter(|(name, _)| {
                *name != "require_collector_lease_migration"
                    && *name != "restore_after_failed_cutover"
            })
            .map(|(_, body)| body)
            .collect();
        Self {
            setup: format!(
                "{CENTRAL_SETUP}{}",
                between(&s.central, "[[ $#", r#"[[ "${slot_slot:-}""#)
            ),
            functions: functions.join("\n"),
            config: between(&s.central, r#"manifest="../"#, r#"[[ "$(stat"#).to_owned(),
            main: between(&s.central, "{\nclaim_slot\n", "").to_owned(),
            source_gate: between(&s.central, "cd \"$current\"\n", "compose_env=").to_owned(),
            preambles: [slot_preamble(h, "c"), slot_preamble(h, "b")],
            slots: &s.slots,
        }
    }

    pub fn preamble(&self, slot: &str) -> &str {
        if slot == "c" {
            &self.preambles[0]
        } else {
            &self.preambles[1]
        }
    }
}

pub struct MatrixCase<'e> {
    pub h: Harness,
    pub env: &'e MatrixEnv,
    pub slot: &'static str,
    pub name: String,
    label: String,
    pub service: String,
    pub collector_unit: String,
    pub issuer_unit: String,
    pub b_unit_source: String,
    pub state: String,
    pub current: String,
    pub staging: String,
    pub backup: String,
    pub prior_backup: String,
    pub active: String,
    pub live_po: String,
    pub previous_pair: String,
    pub host: &'static str,
    pub db_port: u16,
    pub installed: String,
    pub previous: String,
    pub origin_pair: String,
    pub manager: String,
    pub body: String,
    pub expect: CentralExpect,
}

#[track_caller]
pub fn wr(path: impl AsRef<Path>, content: impl AsRef<[u8]>) {
    let path = path.as_ref();
    mkdir(path.parent().expect("file has a parent"));
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, content.as_ref()))
        .unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

#[track_caller]
pub fn mkdir(path: impl AsRef<Path>) {
    let path = path.as_ref();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(path)
        .unwrap_or_else(|e| panic!("mkdir {}: {e}", path.display()));
}

#[track_caller]
pub fn touch(path: impl AsRef<Path>) {
    wr(path, "");
}

#[track_caller]
pub fn rd(path: impl AsRef<Path>) -> String {
    read(path)
}

#[track_caller]
pub fn chmod(path: impl AsRef<Path>, mode: u32) {
    let path = path.as_ref();
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .unwrap_or_else(|e| panic!("chmod {}: {e}", path.display()));
}

#[track_caller]
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) {
    let from = from.as_ref();
    fs::rename(from, to).unwrap_or_else(|e| panic!("rename {}: {e}", from.display()));
}

pub fn is_symlink(path: impl AsRef<Path>) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

pub fn is_file(path: impl AsRef<Path>) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file())
}

pub fn is_dir(path: impl AsRef<Path>) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_dir())
}

fn starts_any(call: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| call.starts_with(p))
}

pub fn mutated(calls: &[String]) -> bool {
    calls.iter().any(|c| starts_any(c, &MUTATIONS))
}

pub fn with_prefix(calls: &[String], prefixes: &[&str]) -> Vec<String> {
    calls
        .iter()
        .filter(|c| starts_any(c, prefixes))
        .cloned()
        .collect()
}

pub fn prefixed(prefix: &str, units: &[&str]) -> Vec<String> {
    units.iter().map(|u| format!("{prefix}{u}")).collect()
}

pub fn activates_previous(calls: &[String]) -> bool {
    calls
        .iter()
        .any(|c| c.starts_with("pair activate ") && c.ends_with("/previous"))
}

pub fn manifest_json(revision: &str, identity: &str) -> String {
    format!(
        r#"{{"schema_version": 1, "source_revision": "{revision}", "go": {{"goarch": "arm64"}}, "architecture": "arm64", "image_id": "{identity}"}}"#
    )
}

pub fn container(slots: &Slots, slot: &str) -> String {
    let unit = slot_field(slots, slot, "collector_unit");
    unit.strip_suffix(".service").unwrap_or(unit).to_owned()
}

pub fn now_unix() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_secs();
    i64::try_from(secs).expect("unix time fits in i64")
}

impl<'e> MatrixCase<'e> {
    fn new(env: &'e MatrixEnv, slot: &'static str, name: &str) -> Self {
        let h = Harness::new();
        let state_dir = h.temp_dir();
        chmod(&state_dir, 0o700);
        let state = state_dir.to_string_lossy().into_owned();
        let field = |key| slot_field(env.slots, slot, key).to_owned();
        let mut m = Self {
            env,
            slot,
            name: name.to_owned(),
            label: format!("{slot} {name}"),
            service: field("service"),
            collector_unit: field("collector_unit"),
            issuer_unit: field("issuer_unit"),
            b_unit_source: format!(
                "{}/{}.container",
                slot_field(env.slots, "b", "unit_dir"),
                container(env.slots, "b")
            ),
            current: format!("{state}/current"),
            staging: format!("{state}/staging"),
            backup: format!("{state}/card-po-{slot}-{CHANGE}"),
            expect: expect_for(name),
            state,
            h,
            prior_backup: String::new(),
            active: String::new(),
            live_po: String::new(),
            previous_pair: String::new(),
            host: PRIMARY_HOST,
            db_port: 5432,
            installed: String::new(),
            previous: String::new(),
            origin_pair: String::new(),
            manager: String::new(),
            body: String::new(),
        };
        m.setup();
        m
    }

    pub fn p(&self, name: &str) -> String {
        format!("{}/{name}", self.state)
    }

    pub fn staged_pair(&self) -> bool {
        self.name.starts_with("staged_")
    }

    pub fn is_check(&self) -> bool {
        self.name.starts_with("check_")
    }

    pub fn is_rollback(&self) -> bool {
        self.name.starts_with(OP_ROLLBACK)
    }

    pub fn issuer_absent(&self) -> bool {
        self.name == "absent_success" || self.name == "absent_candidate_check_failure"
    }

    pub fn image_file(&self, reference: &str) -> String {
        self.p(&format!("images/{}", reference.replace(['/', ':'], "_")))
    }

    pub fn calls(&self) -> Vec<String> {
        lines(self.p("calls"))
    }

    pub fn invoke(&self, mode: &str, failure: &str) -> Output {
        let fixture_case = if failure.is_empty() {
            format!("maintenance_{mode}")
        } else {
            format!("maintenance_{mode}_{failure}")
        };
        run(&self.h, &self.body, Path::new(&self.state), &fixture_case)
    }

    #[track_caller]
    pub fn require(&self, ok: bool, message: &str, r: &Output) {
        require(ok, &format!("{}: {message}", self.label), r);
    }

    pub fn runtimes(&self, want: &str) -> bool {
        rd(self.p("issuer.runtime")) == want && rd(self.p("collector.runtime")) == want
    }

    pub fn dir_pair(dir: &str, revision: &str, id: &str) -> String {
        let meta = fs::metadata(dir).unwrap_or_else(|e| panic!("stat {dir}: {e}"));
        format!("{dir} {}:{} {revision} {id} {id}\n", meta.dev(), meta.ino())
    }

    pub fn collector_image(&self) -> &str {
        slot_field(self.env.slots, "c", "collector_image")
    }

    pub fn issuer_image(&self) -> &str {
        slot_field(self.env.slots, "c", "issuer_image")
    }

    pub fn foreign_endpoint(&self) -> (&'static str, &'static str) {
        if self.slot == "c" {
            (OTHER_POOLER, "6000")
        } else {
            ("100.100.1.8", "6001")
        }
    }

    pub fn unit_file(&self) -> String {
        self.p(&format!(
            "units/{}.container",
            container(self.env.slots, self.slot)
        ))
    }

    fn run(mut self) {
        if self.staged_pair() {
            self.run_staged();
        } else if self.name.starts_with("maintenance_") {
            self.run_maintenance();
        } else {
            self.run_central();
        }
    }

    pub fn source_revision(&self, path: &str) -> String {
        let out = self
            .h
            .bash(&Cmd::new(r#"jq -r '.source_revision // ""' "$1""#).arg(path));
        succeeds(&format!("decode {path}"), &out);
        out.stdout.trim_end_matches('\n').to_owned()
    }
}

fn run_case(env: &MatrixEnv, slot: &'static str, name: &str) -> bool {
    catch_unwind(AssertUnwindSafe(|| MatrixCase::new(env, slot, name).run())).is_ok()
}

fn run_worker(env: &MatrixEnv, runs: &[(&'static str, String)], next: &AtomicUsize) -> Vec<String> {
    let mut failed = Vec::new();
    while let Some((slot, name)) = runs.get(next.fetch_add(1, Ordering::Relaxed)) {
        if !run_case(env, slot, name) {
            failed.push(format!("{slot}/{name}"));
        }
    }
    failed
}

#[test]
fn central_cutover_matrix() {
    let h = Harness::new();
    let env = MatrixEnv::new(&h);
    let runs = matrix_runs();
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let failed = run_worker(&env, &runs, &next);
                failures
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(failed);
            });
        }
    });
    let failures = failures
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(
        failures.is_empty(),
        "{} of {} matrix cases failed: {failures:?}",
        failures.len(),
        runs.len()
    );
}
