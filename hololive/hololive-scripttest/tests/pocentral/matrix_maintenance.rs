use std::fs;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use hololive_scripttest::{Output, exists, remove, symlink};

use super::central::{
    MODE_QUIESCE, MODE_RESUME, NEW_REVISION, OLD_ID, OLD_REVISION, PRIMARY_HOST, require, run,
};
use super::matrix::{
    GUARDED_HOLD, HELD_START, MatrixCase, OP_ROLLBACK, OTHER_POOLER, SC_CANDIDATE_CHECK,
    SC_COLLECTED143, SC_FOREIGN_GUARD, SC_FOREIGN_HOLD, SC_OTHER_INVOCATION, SC_ROLLBACK_CROSS,
    SC_SUCCESS, ST_FALSE, ST_OLD, ST_TRUE, UNCONFIRMED, is_dir, is_file, is_symlink, mutated,
    prefixed, rd, touch, with_prefix, wr,
};
use super::transfer::sha256_hex;

pub const FAIL_QUIESCE: [&str; 19] = [
    "mask_failure",
    "stop_failure",
    "stop_other_invocation",
    "stop_missing_job",
    "stop_stale_job",
    "stop_peer_restarted",
    "mask_race",
    "guard_failure",
    "guard_check_failure",
    "foreign_guard",
    "arm_collector_profile",
    "stop_control_pid",
    "collector_143",
    "collected_143",
    "died_duplicate",
    "died_other_cid",
    "died_stale",
    "stop_terminal_invocation",
    "stop_leftover_id",
];

pub const INCOMPLETE_STOPS: [&str; 11] = [
    "stop_other_invocation",
    "stop_missing_job",
    "stop_stale_job",
    "stop_peer_restarted",
    "mask_race",
    "collector_143",
    "collected_143",
    "died_duplicate",
    "died_stale",
    "died_other_cid",
    "stop_terminal_invocation",
];

pub const GUARD_REFUSALS: [&str; 4] = [
    "guard_failure",
    "guard_check_failure",
    SC_FOREIGN_GUARD,
    "arm_collector_profile",
];

pub const PARTIAL_STOPS: [&str; 4] = [
    "mask_failure",
    "stop_failure",
    "stop_control_pid",
    "stop_leftover_id",
];

pub const CANDIDATE_CHANGES: [&str; 4] = [
    "candidate_unit_changed",
    "candidate_profile_changed",
    "candidate_image_overlay_changed",
    "candidate_endpoint_overlay_changed",
];

pub fn no_output() -> Output {
    Output {
        stdout: String::new(),
        stderr: String::new(),
        exit_code: 0,
    }
}

pub fn index(calls: &[String], call: &str) -> isize {
    calls.iter().position(|c| c == call).map_or(-1, |i| {
        isize::try_from(i).expect("call index fits in isize")
    })
}

pub struct MaintenanceRun<'m, 'e> {
    pub m: &'m MatrixCase<'e>,
    pub scenario: String,
    pub hold: String,
    pub release: String,
    pub unit_path: String,
    pub candidate_definition: String,
    pub overlay: String,
    pub changed_overlay: String,
    pub masks: [String; 2],
    pub guards: [String; 2],
}

impl MatrixCase<'_> {
    pub fn run_maintenance(&self) {
        let masks = [
            self.p(&format!("system-units/{}", self.issuer_unit)),
            self.p(&format!("system-units/{}", self.collector_unit)),
        ];
        let mut s = MaintenanceRun {
            m: self,
            scenario: self
                .name
                .strip_prefix("maintenance_")
                .unwrap_or(&self.name)
                .to_owned(),
            hold: self.p(&format!("po-{}.hold", self.slot)),
            release: self.release_dir(),
            unit_path: String::new(),
            candidate_definition: String::new(),
            overlay: String::new(),
            changed_overlay: String::new(),
            guards: [format!("{}.guard", masks[0]), format!("{}.guard", masks[1])],
            masks,
        };
        wr(self.p("source.profile"), "reviewed candidate profile\n");
        if self.slot == "c" {
            wr(format!("{}/.source-revision", self.current), OLD_REVISION);
        }
        if s.refused_before_snapshot() || !s.quiesce() {
            return;
        }
        s.install_candidate();
        if s.scenario == SC_ROLLBACK_CROSS || s.scenario.starts_with("rollback_") {
            s.rollback();
        } else {
            s.resume();
        }
    }
}

impl MaintenanceRun<'_, '_> {
    pub fn is(&self, scenarios: &[&str]) -> bool {
        scenarios.contains(&self.scenario.as_str())
    }

    pub fn in_hold(&self, name: &str) -> String {
        format!("{}/{name}", self.hold)
    }

    pub fn in_release(&self, name: &str) -> String {
        format!("{}/{name}", self.release)
    }

    pub fn assert_new_manager_blocks(&self) {
        let m = self.m;
        for unit in [&m.issuer_unit, &m.collector_unit] {
            let attempted = run(
                &m.h,
                &format!("{}\nsystemctl start {unit}\n", m.manager),
                Path::new(&m.state),
                "maintenance_boot",
            );
            m.require(
                attempted.exit_code == 8,
                "persistent admission denied after reboot",
                &attempted,
            );
        }
    }

    pub fn assert_held(&self, r: &Output) {
        let m = self.m;
        m.require(
            is_dir(&self.hold) && rd(self.in_hold("backup")).trim() == m.backup,
            "hold ownership retained",
            r,
        );
        for mask in &self.masks {
            let target = fs::read_link(mask);
            m.require(
                target.is_ok_and(|t| t == Path::new("/dev/null")),
                "persistent masks",
                r,
            );
        }
        m.require(
            rd(m.p("issuer.running")) == ST_FALSE && rd(m.p("collector.running")) == ST_FALSE,
            "writers inactive",
            r,
        );
    }

    pub fn refused_before_snapshot(&self) -> bool {
        let m = self.m;
        match self.scenario.as_str() {
            "operator_mask" => {
                symlink("/dev/null", &self.masks[0]);
                let r = m.invoke(MODE_QUIESCE, "");
                m.require(
                    r.exit_code != 0 && !exists(&m.backup) && !exists(&self.hold),
                    "refuse unrelated mask before snapshot",
                    &r,
                );
                m.require(
                    is_symlink(&self.masks[0]) && !mutated(&m.calls()),
                    "unrelated mask untouched",
                    &r,
                );
            }
            "lock_busy" => {
                let held = fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(m.p(&format!("po-{}.lock", m.slot)))
                    .expect("open lock");
                held.try_lock().expect("flock");
                let r = m.invoke(MODE_QUIESCE, "");
                drop(held);
                m.require(
                    r.exit_code != 0 && !exists(&m.backup) && m.calls().is_empty(),
                    "competing operation rejected by slot lock",
                    &r,
                );
            }
            _ => return false,
        }
        true
    }

    pub fn quiesce(&self) -> bool {
        let m = self.m;
        if self.scenario == SC_FOREIGN_GUARD {
            wr(&self.guards[1], "operator guard\n");
        }
        if m.slot == "c" && self.scenario == SC_SUCCESS {
            touch(m.p("pending-suffix"));
        }
        let failure = if self.scenario.starts_with("load_") || self.is(&FAIL_QUIESCE) {
            self.scenario.as_str()
        } else {
            ""
        };
        let r = m.invoke(MODE_QUIESCE, failure);
        if self.refused_quiesce(&r) {
            return false;
        }
        if self.is(&["collector_143", SC_COLLECTED143]) {
            self.require_abnormal_stop_evidence(&r);
        }
        if self.is(&INCOMPLETE_STOPS) {
            self.require_incomplete_stop(&r);
            return false;
        }
        if self.is(&PARTIAL_STOPS) {
            self.require_partial_stop(&r);
            return false;
        }
        m.require(r.exit_code == 0, "original pair quiesced", &r);
        self.assert_held(&r);
        self.require_quiesced(&r);
        true
    }

    pub fn refused_quiesce(&self, r: &Output) -> bool {
        let m = self.m;
        if self.scenario == "previous_candidate" {
            m.require(
                r.exit_code != 0
                    && !exists(&self.hold)
                    && with_prefix(&m.calls(), &["podman load ", "systemctl stop ", HELD_START])
                        .is_empty(),
                "wrong original route or retained candidate cannot open the migration window",
                r,
            );
        } else if self.scenario.starts_with("load_") {
            m.require(
                r.exit_code != 0
                    && !exists(&self.hold)
                    && with_prefix(
                        &m.calls(),
                        &["mask link ", "systemctl stop ", "systemctl restart "],
                    )
                    .is_empty(),
                "changed live pair rejected before hold",
                r,
            );
        } else if self.is(&GUARD_REFUSALS) {
            self.require_guard_refusal(r);
        } else {
            return false;
        }
        true
    }

    pub fn require_guard_refusal(&self, r: &Output) {
        let m = self.m;
        m.require(
            r.exit_code != 0
                && r.stderr.contains(UNCONFIRMED)
                && !exists(self.in_hold("quiesced"))
                && with_prefix(
                    &m.calls(),
                    &["systemctl stop ", "guard seal ", "systemctl restart "],
                )
                .is_empty(),
            "no writer stop without both effective reviewed guards",
            r,
        );
        if self.scenario == SC_FOREIGN_GUARD {
            m.require(
                rd(&self.guards[1]) == "operator guard\n"
                    && !is_symlink(&self.masks[0])
                    && !is_symlink(&self.masks[1]),
                "foreign guard not replaced or adopted",
                r,
            );
        }
    }

    pub fn require_incomplete_stop(&self, r: &Output) {
        let m = self.m;
        if self.is(&["stop_peer_restarted", "mask_race"]) {
            m.require(
                !m.calls()
                    .contains(&format!("systemctl stop {}", m.collector_unit)),
                "changed peer not accepted as captured after issuer stop",
                r,
            );
        }
        m.require(
            r.exit_code != 0 && r.stderr.contains(UNCONFIRMED) && !exists(self.in_hold("quiesced")),
            "no receipt for wrong or absent stop job",
            r,
        );
        let before = m.calls().len();
        for mode in [MODE_RESUME, OP_ROLLBACK] {
            let refused = m.invoke(mode, "");
            m.require(
                refused.exit_code != 0 && !mutated(&m.calls()[before..]),
                "incomplete stop cannot release the pair",
                &refused,
            );
        }
    }

    pub fn require_abnormal_stop_evidence(&self, r: &Output) {
        let m = self.m;
        let log = rd(format!("{}/guarded-stop.log", m.backup));
        let anchor = format!(
            "unit={} stop=true invocation={}1",
            m.collector_unit,
            "0".repeat(31)
        );
        let outcome = log.split_once(&anchor).map(|(_, outcome)| outcome);
        let marker = if self.scenario == SC_COLLECTED143 {
            "ActiveState=inactive"
        } else {
            "ExecMainStatus=143"
        };
        let evidence = outcome.is_some_and(|outcome| {
            let first = outcome.split_once('\n').map_or(outcome, |(first, _)| first);
            first.contains("exit_status=143")
                && outcome.contains(&format!("unit={} unconfirmed", m.collector_unit))
                && outcome.contains(marker)
        });
        m.require(
            evidence && is_symlink(&self.masks[1]) && !exists(m.p("collector.exit")),
            "matched manager stop and abnormal collector result survive manager collection",
            r,
        );
    }

    pub fn require_partial_stop(&self, r: &Output) {
        let m = self.m;
        m.require(
            r.exit_code != 0
                && exists(&self.hold)
                && exists(format!("{}/snapshot-complete", m.backup)),
            "partial failure retains recovery",
            r,
        );
        m.require(
            with_prefix(&m.calls(), &["systemctl restart "]).is_empty(),
            "no old writer restart",
            r,
        );
        m.require(
            rd(m.p("issuer.running")) == ST_FALSE && is_symlink(&self.masks[0]),
            "issuer stopped first",
            r,
        );
        let collector = if self.scenario == "stop_failure" {
            ST_TRUE
        } else {
            ST_FALSE
        };
        m.require(
            rd(m.p("collector.running")) == collector,
            "stop outcome preserved",
            r,
        );
        m.require(
            !is_symlink(&self.masks[1])
                && is_file(&self.guards[1])
                && !exists(self.in_hold("quiesced"))
                && r.stderr.contains(UNCONFIRMED),
            "persistent guard retained, no receipt",
            r,
        );
        self.assert_new_manager_blocks();
        let before = m.calls().len();
        let rejected = m.invoke(MODE_RESUME, "");
        m.require(
            rejected.exit_code != 0 && !mutated(&m.calls()[before..]),
            "incomplete hold cannot resume",
            &rejected,
        );
    }

    pub fn require_quiesced(&self, r: &Output) {
        let m = self.m;
        if self.scenario == SC_SUCCESS {
            let before = m.calls().len();
            let refused = m.invoke(OP_ROLLBACK, "");
            m.require(
                refused.exit_code != 0 && !mutated(&m.calls()[before..]),
                "card transition never issues rollback authority",
                &refused,
            );
        }
        m.require(
            rd(self.in_hold("quiesced")) == GUARDED_HOLD
                && !exists(&self.guards[0])
                && !exists(&self.guards[1]),
            "both guards sealed before versioned receipt",
            r,
        );
        m.require(
            rd(self.in_release("previous/unit.container")) == m.installed
                && !exists(self.in_release("candidate")),
            "old unit preserved without premature candidate",
            r,
        );
        m.require(
            rd(m.image_file(&format!("{}:prod", m.collector_image()))) == ST_OLD
                && rd(m.p("dropin")) == "initial",
            "quiesce does not publish candidate",
            r,
        );
        self.require_stop_order(r);
        self.require_held_state(r);
    }

    pub fn require_stop_order(&self, r: &Output) {
        let m = self.m;
        let calls = m.calls();
        let stops = with_prefix(&calls, &["systemctl stop "]);
        m.require(
            stops == prefixed("systemctl stop ", &[&m.issuer_unit, &m.collector_unit]),
            "issuer-first stop",
            r,
        );
        let at = |prefix: &str, unit: &str| index(&calls, &format!("{prefix}{unit}"));
        let last_arm = at("guard arm ", &m.issuer_unit).max(at("guard arm ", &m.collector_unit));
        let first_seal =
            at("guard seal ", &m.issuer_unit).min(at("guard seal ", &m.collector_unit));
        m.require(
            last_arm >= 0
                && first_seal >= 0
                && last_arm < index(&calls, &stops[0])
                && index(&calls, &stops[stops.len() - 1]) < first_seal,
            "both guards before stop and both stop outcomes before mask reload",
            r,
        );
    }

    pub fn require_held_state(&self, r: &Output) {
        let m = self.m;
        touch(m.p("db.stopped"));
        let before = m.calls().len();
        let checked = m.invoke("check", "");
        let competed = m.invoke(MODE_QUIESCE, "");
        m.require(
            checked.exit_code != 0 && competed.exit_code != 0 && !mutated(&m.calls()[before..]),
            "held state is not completed or replaceable",
            &checked,
        );
        if self.scenario == "reboot" {
            remove(m.p("issuer.exit"));
            self.assert_new_manager_blocks();
            self.assert_held(r);
        }
    }

    pub fn install_candidate(&mut self) {
        let m = self.m;
        self.candidate_definition.clone_from(&m.installed);
        self.unit_path = m.unit_file();
        wr(&self.unit_path, &self.candidate_definition);
        if m.slot == "c" {
            wr(format!("{}/.source-revision", m.current), NEW_REVISION);
        } else {
            wr(
                &self.unit_path,
                rd(format!("{}/{}", m.staging, m.b_unit_source)),
            );
            require(
                rd(&self.unit_path) == self.candidate_definition
                    && !exists(format!("{}/.source-revision", m.current)),
                "b: actual staged candidate installed without source marker",
                &no_output(),
            );
        }
        remove(m.p("db.stopped"));
        self.damage();
    }

    pub fn damage(&mut self) {
        let m = self.m;
        match self.scenario.as_str() {
            "other_exit" => wr(m.p("issuer.exit"), "137\n"),
            SC_OTHER_INVOCATION => wr(m.p("issuer.invocation"), format!("{}2", "0".repeat(31))),
            "missing_stop_receipt" => remove(self.in_hold("quiesced")),
            "blank_receipt" => self.blank_receipt(),
            "leftover_container" => touch(m.p("collector.leftover")),
            "inventory_unavailable" => touch(m.p("inventory-unavailable")),
            "capacity_exhausted" => wr(m.p("compose.env"), "COLLECTOR_POSTGRES_POOL_MAX_CONNS=8\n"),
            _ => {}
        }
        self.damage_receipts();
        self.damage_inputs();
    }

    pub fn blank_receipt(&self) {
        let m = self.m;
        wr(self.in_hold("quiesced"), "");
        let before = m.calls().len();
        let refused = m.invoke(OP_ROLLBACK, "");
        m.require(
            refused.exit_code != 0 && !mutated(&m.calls()[before..]),
            "a blank stop receipt cannot release masks on rollback",
            &refused,
        );
    }

    pub fn damage_receipts(&self) {
        let m = self.m;
        if self.scenario == "wrong_endpoint" || self.scenario.starts_with("rollback_") {
            wr(
                &self.unit_path,
                m.installed
                    .replace(PRIMARY_HOST, OTHER_POOLER)
                    .replace("POSTGRES_PORT=5432", "POSTGRES_PORT=6000")
                    .replace("POSTGRES_PORT=5433", "POSTGRES_PORT=6001"),
            );
            return;
        }
        match self.scenario.as_str() {
            "origin_receipt_changed" => {
                let (host, port) = m.foreign_endpoint();
                wr(
                    format!("{}/collector.endpoint", m.backup),
                    format!("{host}|{port}\n"),
                );
            }
            "copied_hold_receipt" => {
                let receipt = self.in_hold("card-candidate");
                remove(&receipt);
                wr(&receipt, rd(format!("{}/card-candidate", m.backup)));
            }
            "lost_seal" => remove(format!("{}/transport.sha256", m.backup)),
            "seal_changed" => wr(
                format!("{}/transport-files.sha256", m.staging),
                "other transport\n",
            ),
            _ => {}
        }
    }

    pub fn damage_inputs(&mut self) {
        let m = self.m;
        match self.scenario.as_str() {
            "source_changed" => self.change_source(),
            "installed_unit_changed" => wr(
                &self.unit_path,
                format!("{}Environment=EXTRA=changed\n", self.candidate_definition),
            ),
            "helper_changed" => {
                let helper = format!("{}/scripts/deploy/lib/compose-env.sh", m.staging);
                wr(
                    &helper,
                    format!(
                        "{}\ntouch \"{}/unreviewed-helper-ran\"\n",
                        rd(&helper),
                        m.state
                    ),
                );
            }
            "migration_changed" => wr(
                format!(
                    "{}/hololive/hololive-api/scripts/migrations/001_schema_epoch4_baseline.sql",
                    m.staging
                ),
                "-- changed\n",
            ),
            "source_manifest_changed" => wr(
                format!("{}/source-files.sha256", m.staging),
                format!(
                    "{}  {}\n",
                    sha256_hex(&rd(&self.unit_path)),
                    m.b_unit_source
                ),
            ),
            "identity_changed" => wr(
                m.image_file(&format!("{}:candidate", m.collector_image())),
                ST_OLD,
            ),
            "inputs_changed" => wr(format!("{}/collector-image-id", m.staging), OLD_ID),
            _ => self.damage_hold(),
        }
    }

    pub fn change_source(&self) {
        let m = self.m;
        if m.slot == "c" {
            wr(format!("{}/.source-revision", m.current), "c".repeat(40));
        } else {
            let staged = format!("{}/{}", m.staging, m.b_unit_source);
            wr(&staged, format!("{}# unreviewed source\n", rd(&staged)));
        }
    }

    pub fn damage_hold(&mut self) {
        let m = self.m;
        match self.scenario.as_str() {
            SC_FOREIGN_HOLD => wr(self.in_hold("backup"), format!("{}-foreign\n", m.backup)),
            "mask_replaced" => {
                remove(&self.masks[0]);
                symlink("/dev/null", &self.masks[0]);
            }
            "incomplete_hold" => remove(&self.masks[1]),
            scenario if CANDIDATE_CHANGES.contains(&scenario) => self.change_candidate(),
            _ => {}
        }
    }

    pub fn change_candidate(&mut self) {
        let m = self.m;
        let failed = m.invoke(MODE_RESUME, SC_CANDIDATE_CHECK);
        m.require(
            failed.exit_code != 0,
            "retain candidate after validation failure",
            &failed,
        );
        self.assert_held(&failed);
        match self.scenario.as_str() {
            "candidate_unit_changed" => wr(
                &self.unit_path,
                format!("{}Environment=EXTRA=changed\n", self.candidate_definition),
            ),
            "candidate_profile_changed" => wr(m.p("source.profile"), "unreviewed profile\n"),
            _ => {
                self.overlay = self.in_release("candidate/50-worker-profile.conf");
                let extra = if self.scenario == "candidate_image_overlay_changed" {
                    "Image=unreviewed\n"
                } else {
                    "Environment=POSTGRES_PORT=5432\n"
                };
                self.changed_overlay = rd(&self.overlay) + extra;
                wr(&self.overlay, &self.changed_overlay);
            }
        }
    }
}
