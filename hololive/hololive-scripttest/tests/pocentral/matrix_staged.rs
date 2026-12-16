use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use hololive_scripttest::{Output, exists, remove, symlink};

use super::central::{MODE_QUIESCE, MODE_RESUME, NEW_REVISION, OLD_ID, OLD_REVISION, run};
use super::matrix::{
    GUARDED_HOLD, HELD_START, MatrixCase, OP_ROLLBACK, SC_CANDIDATE_CHECK, SC_DATABASE_QUERY,
    SC_ERROR_LOG, SC_FOREIGN_HOLD, SC_OTHER_INVOCATION, SC_SUCCESS, SC_UNIT_NOT_STAGED, ST_NEW,
    ST_OLD, ST_TRUE, UNCONFIRMED, activates_previous, chmod, is_file, is_symlink, mkdir, mutated,
    prefixed, rd, rename, touch, with_prefix, wr,
};
use super::transfer::sha256_hex;

const UNPROVEN_STAGING: [&str; 9] = [
    SC_UNIT_NOT_STAGED,
    "archive_drift",
    "partial_transport",
    "origin_stale",
    "other_owner",
    "other_invocation",
    "other_cid",
    "unsafe_stage",
    "running_other_endpoint_origin",
];

const HOLD_DAMAGE: [&str; 8] = [
    "absent_hold",
    SC_FOREIGN_HOLD,
    "missing_seal",
    "changed_seal",
    "wrong_window",
    "wrong_boot",
    "wrong_tool",
    "profile_drift",
];

const RESUME_FAILURES: [&str; 6] = [
    SC_ERROR_LOG,
    "missing_start_record",
    "old_start_cid",
    "expire_after_issuer",
    "expire_after_unmask",
    "expired_late_notify_client",
];

struct StagedRun<'m, 'e> {
    m: &'m MatrixCase<'e>,
    scenario: String,
    hold: String,
    expected_active: String,
    masks: [String; 2],
}

fn drop_group_write(path: &Path) {
    let meta =
        fs::symlink_metadata(path).unwrap_or_else(|e| panic!("stat {}: {e}", path.display()));
    if meta.file_type().is_symlink() {
        return;
    }
    chmod(path, meta.permissions().mode() & 0o777 & !0o022);
    if meta.is_dir() {
        for entry in fs::read_dir(path).unwrap_or_else(|e| panic!("open {}: {e}", path.display())) {
            drop_group_write(&entry.expect("staging entry").path());
        }
    }
}

fn count_of(calls: &[String], call: &str) -> usize {
    calls.iter().filter(|c| *c == call).count()
}

fn is_start_stamp(stamp: &str) -> bool {
    let Some((secs, micros)) = stamp
        .strip_prefix('@')
        .and_then(|rest| rest.split_once('.'))
    else {
        return false;
    };
    !secs.is_empty()
        && secs.bytes().all(|b| b.is_ascii_digit())
        && micros.len() == 6
        && micros.bytes().all(|b| b.is_ascii_digit())
}

fn fields(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

impl MatrixCase<'_> {
    pub fn run_staged(&mut self) {
        drop_group_write(Path::new(&self.staging));
        let kernel_boot = self.p("boot-id");
        wr(&kernel_boot, "c9b38886-755a-444a-9cb8-74cfb379012f\n");
        chmod(&kernel_boot, 0o444);
        self.body = self.body.replace(
            "/proc/sys/kernel/random/boot_id",
            r#""$fixture_root/boot-id""#,
        );
        let generic = run(
            &self.h,
            &self.body,
            Path::new(&self.state),
            "generic_deploy",
        );
        self.require(
            generic.exit_code != 0 && !mutated(&self.calls()),
            "generic automatic restoration path cannot consume sealed staging",
            &generic,
        );
        let this: &MatrixCase<'_> = self;
        let mut s = StagedRun {
            m: this,
            scenario: this.name.trim_start_matches("staged_").to_owned(),
            hold: this.p("po-b.hold"),
            expected_active: this.origin_pair.clone(),
            masks: [
                this.p(&format!("system-units/{}", this.issuer_unit)),
                this.p(&format!("system-units/{}", this.collector_unit)),
            ],
        };
        s.prepare_quiesce();
        if !s.quiesce() {
            return;
        }
        s.damage_hold();
        s.resume();
    }
}

impl StagedRun<'_, '_> {
    fn masks_held(&self) -> bool {
        is_symlink(&self.masks[0]) && is_symlink(&self.masks[1])
    }

    fn both_running(&self, state: &str) -> bool {
        rd(self.m.p("collector.running")) == state && rd(self.m.p("issuer.running")) == state
    }

    fn in_hold(&self, name: &str) -> String {
        format!("{}/{name}", self.hold)
    }

    fn in_backup(&self, name: &str) -> String {
        format!("{}/{name}", self.m.backup)
    }

    fn prepare_quiesce(&mut self) {
        let m = self.m;
        if self.scenario == "already_loaded" {
            for image in [m.collector_image(), m.issuer_image()] {
                wr(m.image_file(&format!("{image}:candidate")), ST_NEW);
            }
        }
        if self.scenario == "partial_transport" {
            let transport = format!("{}/transport-files.sha256", m.staging);
            let text = rd(&transport);
            let first = text
                .split_once('\n')
                .map_or(text.as_str(), |(first, _)| first);
            wr(&transport, format!("{first}\n"));
            wr(m.p("trusted-seal"), sha256_hex(&rd(&transport)));
        }
        self.prepare_unproven();
    }

    fn prepare_unproven(&mut self) {
        let m = self.m;
        match self.scenario.as_str() {
            SC_UNIT_NOT_STAGED => wr(m.unit_file(), m.installed.replace(r#""--container","#, "")),
            "archive_drift" => wr(
                format!("{}/image.tar", m.staging),
                "substituted archive with same manifest",
            ),
            "origin_stale" => wr(
                format!("{}/card-candidate", m.prior_backup),
                m.origin_pair.replace(OLD_REVISION, NEW_REVISION),
            ),
            "other_owner" => {
                let other = m.p("card-po-b-20261001T000000Z");
                mkdir(&other);
                self.expected_active = MatrixCase::dir_pair(&other, OLD_REVISION, OLD_ID);
                wr(format!("{other}/card-candidate"), &self.expected_active);
                wr(&m.active, &self.expected_active);
            }
            SC_OTHER_INVOCATION => wr(
                m.p("collector.invocation"),
                format!("{}7\n", "0".repeat(31)),
            ),
            "other_cid" => wr(m.p("collector.cid"), "7"),
            "unsafe_stage" => symlink(&m.prior_backup, format!("{}/foreign", m.staging)),
            "running_other_endpoint_origin" => touch(m.p("direct-origin")),
            _ => {}
        }
    }

    fn quiesce(&self) -> bool {
        let m = self.m;
        let preflight_failure =
            self.scenario == SC_CANDIDATE_CHECK || self.scenario == SC_DATABASE_QUERY;
        let failure = if preflight_failure || self.scenario == "expire_after_stop" {
            self.scenario.as_str()
        } else {
            ""
        };
        let r = m.invoke(MODE_QUIESCE, failure);
        let calls = m.calls();
        if self.scenario == "expire_after_stop" {
            self.require_expired_stop(&r, &calls);
            return false;
        }
        if preflight_failure {
            self.require_preflight_refusal(&r, &calls);
            return false;
        }
        if UNPROVEN_STAGING.contains(&self.scenario.as_str()) {
            m.require(
                r.exit_code != 0
                    && !exists(&self.hold)
                    && !exists(&m.backup)
                    && (self.scenario != SC_UNIT_NOT_STAGED
                        || r.stderr.contains("install the staged"))
                    && self.both_running(ST_TRUE)
                    && !mutated(&calls)
                    && rd(&m.active) == self.expected_active,
                "staged bytes and admitted owner proven before effects",
                &r,
            );
            return false;
        }
        self.require_quiesced(&r);
        true
    }

    fn require_quiesced(&self, r: &Output) {
        let m = self.m;
        m.require(
            r.exit_code == 0
                && rd(self.in_hold("quiesced")) == GUARDED_HOLD
                && rd(self.in_backup("card-origin")) == m.origin_pair
                && rd(self.in_backup("transport.sha256")).trim() == rd(m.p("trusted-seal")),
            "transport proof and prior admitted publisher retained independently",
            r,
        );
        if self.scenario == "already_loaded" {
            m.require(
                with_prefix(&m.calls(), &["podman load "]).is_empty(),
                "matching candidate images never reloaded",
                r,
            );
        }
    }

    fn require_expired_stop(&self, r: &Output, calls: &[String]) {
        let m = self.m;
        m.require(
            r.exit_code != 0
                && r.stderr.contains(UNCONFIRMED)
                && with_prefix(calls, &["systemctl stop "])
                    == [format!("systemctl stop {}", m.issuer_unit)]
                && is_file(self.in_hold(&format!("{}.stop-cid", m.issuer_unit)))
                && !exists(self.in_hold("quiesced"))
                && with_prefix(calls, &["guard seal "]).is_empty()
                && rd(&m.active) == m.origin_pair,
            "settle the submitted issuer stop; no second stop or seal after expiry",
            r,
        );
    }

    fn pair_intact(&self) -> bool {
        let invocation = format!("{}1", "0".repeat(31));
        ["collector", "issuer"].iter().all(|kind| {
            rd(self.m.p(&format!("{kind}.running"))) == ST_TRUE
                && rd(self.m.p(&format!("{kind}.invocation"))).trim() == invocation
                && rd(self.m.p(&format!("{kind}.runtime"))) == ST_OLD
        })
    }

    fn require_preflight_refusal(&self, r: &Output, calls: &[String]) {
        let m = self.m;
        let check = if self.scenario == SC_DATABASE_QUERY {
            "pair check-database"
        } else {
            "pair check"
        };
        let reached = calls
            .iter()
            .any(|c| c.starts_with(&format!("{check} ")) && c.ends_with("/candidate"));
        m.require(
            reached
                && r.exit_code != 0
                && !exists(&self.hold)
                && rd(&m.active) == m.origin_pair
                && self.pair_intact()
                && with_prefix(
                    calls,
                    &[
                        "guard arm ",
                        "systemctl stop ",
                        HELD_START,
                        "pair activate ",
                    ],
                )
                .is_empty(),
            "incompatible profile or database preflight cannot stop the healthy admitted pair",
            r,
        );
    }

    fn damage_hold(&self) {
        let m = self.m;
        match self.scenario.as_str() {
            "absent_hold" => rename(&self.hold, m.p("unowned-hold")),
            SC_FOREIGN_HOLD => wr(self.in_hold("backup"), &m.prior_backup),
            "missing_seal" => remove(self.in_backup("transport.sha256")),
            "changed_seal" => wr(m.p("trusted-seal"), "e".repeat(64)),
            "wrong_window" => {
                let approved = rd(m.p("approved-origin"));
                wr(
                    m.p("approved-origin"),
                    format!("{}{}", "9".repeat(32), &approved[32..]),
                );
            }
            "wrong_boot" => {
                let next = m.p("next-boot-id");
                wr(&next, "28ceceb9-e349-4d7c-b6a7-1f77ee31b4f0\n");
                chmod(&next, 0o444);
                rename(&next, m.p("boot-id"));
            }
            "wrong_tool" => wr(
                m.p("approved-origin"),
                rd(m.p("approved-origin")).replace(
                    &format!("{}1\n", "0".repeat(39)),
                    &format!("{}\n", "f".repeat(40)),
                ),
            ),
            "profile_drift" => {
                let profile = format!("{}/candidate/profile.json", m.release_dir());
                wr(&profile, "substituted valid profile");
                wr(m.p("source.profile"), rd(&profile));
            }
            _ => {}
        }
    }

    fn resume(&self) {
        let m = self.m;
        let before = m.calls().len();
        let failure = if RESUME_FAILURES.contains(&self.scenario.as_str()) {
            self.scenario.as_str()
        } else {
            ""
        };
        let r = m.invoke(MODE_RESUME, failure);
        let after = m.calls()[before..].to_vec();
        if self.resume_refused(&r, &after, before) {
            return;
        }
        m.require(
            with_prefix(&after, &[HELD_START, "systemctl restart "])
                == prefixed(HELD_START, &[&m.issuer_unit, &m.collector_unit])
                && !activates_previous(&after),
            "only guarded original start requests, no automatic restoration",
            &r,
        );
        match self.scenario.as_str() {
            SC_SUCCESS | "already_loaded" => self.require_activated(&r),
            "missing_start_record" | "old_start_cid" => self.require_unconfirmed_start(&r, &after),
            _ => self.require_held_after_log(&r),
        }
    }

    fn resume_refused(&self, r: &Output, after: &[String], before: usize) -> bool {
        let m = self.m;
        match self.scenario.as_str() {
            "expired_late_notify_client" => self.require_expired_late_notify(r, after),
            "expire_after_unmask" => self.require_expired_unmask(r, after),
            "expire_after_issuer" => self.require_expired_issuer(r, after),
            scenario if HOLD_DAMAGE.contains(&scenario) => {
                m.require(
                    r.exit_code != 0
                        && !mutated(after)
                        && self.masks_held()
                        && rd(&m.active) == m.origin_pair,
                    "never release masks without seal and owned current hold",
                    r,
                );
                if scenario == "wrong_tool" {
                    let refused = m.invoke(OP_ROLLBACK, "");
                    m.require(
                        refused.exit_code != 0 && !mutated(&m.calls()[before..]),
                        "rollback cannot substitute the staged tool receipt",
                        &refused,
                    );
                }
            }
            _ => return false,
        }
        true
    }

    fn require_expired_unmask(&self, r: &Output, after: &[String]) {
        let m = self.m;
        m.require(
            r.exit_code != 0
                && r.stderr.contains(UNCONFIRMED)
                && is_symlink(&self.masks[1])
                && with_prefix(after, &["systemctl unmask "])
                    == [format!("systemctl unmask {}", m.issuer_unit)]
                && with_prefix(after, &[HELD_START, "systemctl stop ", "guard arm "]).is_empty(),
            "an admitted unmask does not authorize a start or rehold after expiry",
            r,
        );
    }

    fn require_expired_issuer(&self, r: &Output, after: &[String]) {
        let m = self.m;
        m.require(
            r.exit_code != 0
                && r.stderr.contains(UNCONFIRMED)
                && with_prefix(after, &[HELD_START]) == [format!("{HELD_START}{}", m.issuer_unit)]
                && is_file(self.in_backup(&format!("resume-{}.start", m.issuer_unit)))
                && is_symlink(&self.masks[1])
                && !after.contains(&format!("systemctl unmask {}", m.collector_unit))
                && with_prefix(after, &["systemctl stop "]).is_empty(),
            "settle issuer start; collector remains masked and no expired rehold is submitted",
            r,
        );
    }

    fn require_unconfirmed_start(&self, r: &Output, after: &[String]) {
        let m = self.m;
        m.require(
            r.exit_code != 0
                && r.stderr.contains(UNCONFIRMED)
                && !exists(self.in_hold("quiesced"))
                && !exists(self.in_backup(&format!("resume-{}.start", m.collector_unit)))
                && rd(m.p("collector.running")) == ST_TRUE
                && !after.contains(&format!("systemctl stop {}", m.collector_unit))
                && rd(&m.active) == m.origin_pair,
            "running collector without original manager record is never stopped or certified",
            r,
        );
        self.refuses(OP_ROLLBACK, "no rollback from unconfirmed collector start");
    }

    fn require_held_after_log(&self, r: &Output) {
        let m = self.m;
        m.require(
            r.exit_code != 0
                && r.stderr.contains("[OUTCOME] held:")
                && self.masks_held()
                && rd(self.in_hold("quiesced")) == GUARDED_HOLD
                && rd(&m.active) == m.origin_pair,
            "log failure stops only the admitted start generations; no publisher restored",
            r,
        );
        self.refuses(MODE_RESUME, "repeated post-card activation refused");
        let restored = m.invoke(OP_ROLLBACK, "");
        m.require(
            restored.exit_code == 0
                && !exists(&self.hold)
                && rd(&m.active) == m.origin_pair
                && m.runtimes(ST_OLD),
            "separately authorized confirmed hold may restore the admitted origin, not the pre-card publisher",
            &restored,
        );
    }

    #[track_caller]
    fn refuses(&self, op: &str, message: &str) {
        let m = self.m;
        let before = m.calls().len();
        let refused = m.invoke(op, "");
        m.require(
            refused.exit_code != 0 && !mutated(&m.calls()[before..]),
            message,
            &refused,
        );
    }

    fn late_start_settled(submitted: &[String], observed: &[String]) -> bool {
        submitted.len() == 3
            && is_start_stamp(&submitted[0])
            && submitted[1..] == ["18", "9"]
            && observed.len() >= 5
            && observed[..2] == submitted[..2]
            && observed[2..5]
                == [
                    format!("{}2", "0".repeat(31)),
                    format!("{}5", "0".repeat(63)),
                    "b".repeat(64),
                ]
    }

    fn require_expired_late_notify(&self, r: &Output, after: &[String]) {
        let m = self.m;
        let submitted = fields(&rd(
            self.in_backup(&format!("resume-{}.start-request", m.collector_unit))
        ));
        let observed = fields(&rd(
            self.in_backup(&format!("resume-{}.start", m.collector_unit))
        ));
        let start = format!("{HELD_START}{}", m.collector_unit);
        let at = after.iter().position(|c| *c == start);
        m.require(
            r.exit_code == 9
                && r.stderr.contains(UNCONFIRMED)
                && Self::late_start_settled(&submitted, &observed)
                && is_file(m.p("notify.246s"))
                && !exists(m.p("notify.pending"))
                && rd(m.p("collector.running")) == ST_TRUE
                && !exists(self.in_hold("quiesced"))
                && count_of(after, &start) == 1
                && at.is_some_and(|at| !mutated(&after[at + 1..]))
                && rd(&m.active) == m.origin_pair,
            "expired client failure retains the submitted and settled job without another writer action",
            r,
        );
    }

    fn require_activated(&self, r: &Output) {
        let m = self.m;
        m.require(
            r.exit_code == 0
                && !exists(&self.hold)
                && rd(&m.active) == rd(self.in_backup("card-candidate"))
                && m.runtimes(ST_NEW),
            "activates exactly the staged pair",
            r,
        );
        for (unit, job) in [(&m.issuer_unit, "17"), (&m.collector_unit, "18")] {
            let start = fields(&rd(self.in_backup(&format!("resume-{unit}.start"))));
            m.require(
                start.len() >= 5
                    && start[1..3] == [job.to_owned(), format!("{}2", "0".repeat(31))]
                    && start[4] == "b".repeat(64),
                &format!("retains original {unit} job, invocation and generation"),
                r,
            );
        }
        let checked = m.invoke("check", "");
        m.require(
            checked.exit_code == 0,
            "completion checks both original launched generations",
            &checked,
        );
        wr(m.p("collector.cid"), "9");
        let before = m.calls().len();
        for op in ["check", MODE_RESUME, OP_ROLLBACK] {
            let refused = m.invoke(op, "");
            m.require(
                refused.exit_code != 0 && !mutated(&m.calls()[before..]),
                &format!("{op} cannot adopt a replaced generation or reuse a released hold"),
                &refused,
            );
        }
    }
}
