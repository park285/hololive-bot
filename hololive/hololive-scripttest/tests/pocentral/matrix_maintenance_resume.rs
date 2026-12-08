use hololive_scripttest::{Output, exists, remove};

use super::central::MODE_RESUME;
use super::matrix::{
    GUARDED_HOLD, HELD_START, OP_ROLLBACK, RECOVERY_CASES, SC_ACTIVATION, SC_CANDIDATE_CHECK,
    SC_DATABASE_QUERY, SC_ERROR_LOG, SC_ERROR_LOG_SEAL, SC_FOREIGN_HOLD, SC_ROLLBACK_CROSS,
    SC_SUBSTITUTION, SC_SUCCESS, ST_FALSE, ST_NEW, ST_OLD, ST_TRUE, UNCONFIRMED,
    activates_previous, is_file, is_symlink, mutated, prefixed, rd, with_prefix, wr,
};
use super::matrix_maintenance::{MaintenanceRun, no_output};

const FAILED_RESTORES: [&str; 5] = [
    "rollback_image",
    "rollback_profile",
    "rollback_unhealthy",
    "rollback_issuer_failure",
    "rollback_replaced",
];

const RESUME_FAILURES: [&str; 8] = [
    SC_ACTIVATION,
    SC_CANDIDATE_CHECK,
    SC_DATABASE_QUERY,
    SC_SUBSTITUTION,
    SC_ERROR_LOG,
    "unmask_failure",
    "signal_TERM",
    SC_ERROR_LOG_SEAL,
];

const fn signal_status(name: &str) -> i32 {
    match name.as_bytes() {
        b"TERM" => 143,
        b"INT" => 130,
        b"HUP" => 129,
        _ => 0,
    }
}

struct ProvenStops {
    started: Vec<String>,
    stops: Vec<String>,
    issuer_running: &'static str,
    collector_running: &'static str,
}

impl MaintenanceRun<'_, '_> {
    pub fn rollback(&self) {
        let m = self.m;
        let before = m.calls().len();
        let r = m.invoke(OP_ROLLBACK, "");
        m.require(
            r.exit_code != 0 && !mutated(&m.calls()[before..]),
            "cross-endpoint rollback refused under hold",
            &r,
        );
        self.assert_held(&r);
        if self.scenario == SC_ROLLBACK_CROSS {
            return;
        }
        wr(&self.unit_path, &m.installed);
        let failed_restore = self.is(&FAILED_RESTORES);
        let failure = if failed_restore {
            self.scenario.as_str()
        } else {
            ""
        };
        let before = m.calls().len();
        let r = m.invoke(OP_ROLLBACK, failure);
        if failed_restore {
            self.require_failed_rollback(&r, before);
            return;
        }
        m.require(
            r.exit_code == 0
                && !exists(&self.hold)
                && !is_symlink(&self.masks[0])
                && !is_symlink(&self.masks[1]),
            "coordinated rollback releases owned masks",
            &r,
        );
        m.require(m.runtimes(ST_OLD), "rollback restores original pair", &r);
        m.require(
            rd(&self.unit_path) == m.installed
                && rd(self.in_release("previous/unit.container")) == m.installed,
            "coordinated rollback retains the exact previous unit",
            &r,
        );
    }

    fn require_failed_rollback(&self, r: &Output, before: usize) {
        let m = self.m;
        m.require(
            r.exit_code != 0 && !r.stdout.contains("previous collector/issuer restored"),
            "ready does not hide the failed restored runtime check",
            r,
        );
        let after = &m.calls()[before..];
        if self.scenario == "rollback_replaced" {
            m.require(
                with_prefix(after, &["systemctl stop "])
                    == [format!("systemctl stop {}", m.issuer_unit)]
                    && is_file(&self.guards[1])
                    && rd(m.p("collector.running")) == ST_TRUE
                    && !exists(self.in_hold("quiesced"))
                    && r.stderr.contains(UNCONFIRMED),
                "held rollback never stops replacement or certifies it as the original",
                r,
            );
            self.assert_new_manager_blocks();
            return;
        }
        self.assert_held(r);
        let reopened: &[&str] = if self.scenario == "rollback_issuer_failure" {
            &[&m.issuer_unit]
        } else {
            &[&m.issuer_unit, &m.collector_unit]
        };
        m.require(
            with_prefix(after, &["guard arm "]) == prefixed("guard arm ", reopened)
                && is_file(self.in_hold("quiesced"))
                && rd(self.in_hold("quiesced")) == GUARDED_HOLD,
            "failed manual rollback re-holds only opened units",
            r,
        );
    }

    fn require_pending_target_blocks(&self, before: usize) {
        let m = self.m;
        let calls = m.calls();
        m.require(
            calls.iter().any(|c| c == "lease-proof applied")
                && !calls.iter().any(|c| c == "lease-proof target"),
            "a pending target does not prevent quiescing the applied head",
            &no_output(),
        );
        let blocked = m.invoke(MODE_RESUME, "");
        let actions = &m.calls()[before..];
        m.require(
            blocked.exit_code != 0
                && actions.iter().any(|c| c == "lease-proof target")
                && with_prefix(
                    actions,
                    &[
                        HELD_START,
                        "systemctl restart ",
                        "systemctl unmask ",
                        "pair activate ",
                    ],
                )
                .is_empty(),
            "pending target cannot activate candidate or release either writer",
            &blocked,
        );
        self.assert_held(&blocked);
        remove(m.p("pending-suffix"));
    }

    pub fn resume(&self) {
        let m = self.m;
        let before = m.calls().len();
        if m.slot == "c" && self.scenario == SC_SUCCESS {
            self.require_pending_target_blocks(before);
        }
        let failure = if self.is(&RESUME_FAILURES) || self.is(&RECOVERY_CASES) {
            self.scenario.as_str()
        } else {
            ""
        };
        let r = m.invoke(MODE_RESUME, failure);
        let success = self.is(&[SC_SUCCESS, "reboot"]);
        m.require((r.exit_code == 0) == success, "resume outcome", &r);
        let subsequent = m.calls()[before..].to_vec();
        m.require(
            with_prefix(&subsequent, &["podman load ", "pair capture "]).is_empty(),
            "resume neither reloads nor recaptures",
            &r,
        );
        if success {
            self.require_resumed(&r, &subsequent);
            return;
        }
        m.require(
            exists(&self.hold) && !activates_previous(&subsequent),
            "no automatic direct restoration",
            &r,
        );
        m.require(
            rd(self.in_release("previous/unit.container")) == m.installed
                && !exists(m.p("unreviewed-helper-ran")),
            "recovery unit retained and unverified helper never executed",
            &r,
        );
        if self.is(&RECOVERY_CASES) || self.scenario == "signal_TERM" {
            self.require_recovery(&r, &subsequent);
            self.assert_new_manager_blocks();
            return;
        }
        self.require_failed_resume(&r, &subsequent);
    }

    fn require_resumed(&self, r: &Output, subsequent: &[String]) {
        let m = self.m;
        m.require(
            !exists(&self.hold) && !is_symlink(&self.masks[0]) && !is_symlink(&self.masks[1]),
            "successful resume releases ownership",
            r,
        );
        m.require(
            rd(self.in_release("candidate/unit.container")) == self.candidate_definition,
            "candidate uses actual installed unit",
            r,
        );
        m.require(
            with_prefix(subsequent, &[HELD_START, "systemctl restart "])
                == prefixed(HELD_START, &[&m.issuer_unit, &m.collector_unit]),
            "issuer-first resume",
            r,
        );
        m.require(m.runtimes(ST_NEW), "candidate pair running", r);
        let checked = m.invoke("check", "");
        m.require(
            checked.exit_code == 0,
            "completion check after resume",
            &checked,
        );
        let before = m.calls().len();
        let refused = m.invoke(OP_ROLLBACK, "");
        m.require(
            refused.exit_code != 0 && !mutated(&m.calls()[before..]),
            "accepted card transition cannot resurrect the previous publisher",
            &refused,
        );
    }

    fn require_recovery(&self, r: &Output, subsequent: &[String]) {
        let m = self.m;
        if self.scenario.starts_with("receipt_signal") || self.scenario.starts_with("unmask_reload")
        {
            self.require_pre_start_restore(r, subsequent);
        } else if self.scenario.starts_with("signal_") {
            let name = self
                .scenario
                .rsplit_once('_')
                .map_or(self.scenario.as_str(), |(_, name)| name);
            m.require(
                r.exit_code == signal_status(name)
                    && with_prefix(subsequent, &[HELD_START, "systemctl restart "])
                        == [format!("{HELD_START}{}", m.issuer_unit)]
                    && with_prefix(subsequent, &["systemctl stop "])
                        == [format!("systemctl stop {}", m.issuer_unit)]
                    && rd(self.in_hold("quiesced")) == GUARDED_HOLD,
                "cancel stops only the one launched job",
                r,
            );
            self.assert_held(r);
        } else {
            self.require_proven_stops(r, subsequent);
        }
    }

    fn require_pre_start_restore(&self, r: &Output, subsequent: &[String]) {
        let m = self.m;
        let receipt = self.in_hold("quiesced");
        let intact = self.is(&["receipt_signal", "unmask_reload"]);
        let undo = if self.scenario == "unmask_reload" {
            vec![format!("guard undo-unmask {}", m.issuer_unit)]
        } else {
            Vec::new()
        };
        m.require(
            with_prefix(subsequent, &["systemctl stop "]).is_empty()
                && with_prefix(subsequent, &[HELD_START, "systemctl restart "]).is_empty()
                && with_prefix(subsequent, &["guard undo-unmask "]) == undo
                && exists(&receipt) == intact,
            "only verified pre-start masks can be restored",
            r,
        );
        if self.scenario.starts_with("receipt_signal") {
            m.require(
                r.exit_code == 143 && with_prefix(subsequent, &["systemctl unmask "]).is_empty(),
                "cancellation during receipt invalidation stays before unmask",
                r,
            );
        }
        if intact {
            self.assert_held(r);
            m.require(
                rd(&receipt) == GUARDED_HOLD,
                "prior managed hold retained",
                r,
            );
        }
    }

    fn proven_stop_expectation(&self) -> ProvenStops {
        let m = self.m;
        let both_started =
            self.scenario.starts_with("error_log_") || self.scenario == "late_notify_client";
        let issuer_stopped = both_started || self.is(&["peer_probe_failure", "client_unknown"]);
        let collector_stopped = self.is(&["error_log_evidence_failure", "late_notify_client"]);
        let mut stops = Vec::new();
        if issuer_stopped {
            stops.push(m.issuer_unit.clone());
        }
        if collector_stopped {
            stops.push(m.collector_unit.clone());
        }
        let mut started = vec![m.issuer_unit.clone()];
        if both_started {
            started.push(m.collector_unit.clone());
        }
        ProvenStops {
            started,
            stops,
            issuer_running: if issuer_stopped { ST_FALSE } else { ST_TRUE },
            collector_running: if both_started && !collector_stopped {
                ST_TRUE
            } else {
                ST_FALSE
            },
        }
    }

    fn require_proven_stops(&self, r: &Output, subsequent: &[String]) {
        let m = self.m;
        let expected = self.proven_stop_expectation();
        let started: Vec<&str> = expected.started.iter().map(String::as_str).collect();
        let stops: Vec<&str> = expected.stops.iter().map(String::as_str).collect();
        m.require(
            with_prefix(subsequent, &[HELD_START, "systemctl restart "])
                == prefixed(HELD_START, &started)
                && with_prefix(subsequent, &["systemctl stop "])
                    == prefixed("systemctl stop ", &stops)
                && rd(m.p("issuer.running")) == expected.issuer_running
                && rd(m.p("collector.running")) == expected.collector_running
                && !exists(self.in_hold("quiesced"))
                && r.stderr.contains(UNCONFIRMED),
            "only independently proven first generations stopped; no receipt",
            r,
        );
        if self.scenario == "late_notify_client" {
            m.require(
                is_file(m.p("notify.246s")) && !exists(m.p("notify.pending")),
                "tracked collector job completed after 245s within its own limit",
                r,
            );
        }
    }

    fn require_failed_resume(&self, r: &Output, subsequent: &[String]) {
        let m = self.m;
        if self.scenario == SC_SUBSTITUTION {
            m.require(
                r.stderr.contains(UNCONFIRMED)
                    && !exists(self.in_hold("quiesced"))
                    && !is_symlink(&self.masks[0])
                    && is_file(&self.guards[0])
                    && is_symlink(&self.masks[1])
                    && rd(m.p("issuer.running")) == ST_FALSE
                    && rd(m.p("collector.running")) == ST_FALSE
                    && with_prefix(subsequent, &["systemctl stop "]).is_empty(),
                "failed start with exit 143 is guarded, never adopted as a managed stop",
                r,
            );
        }
        if self.is(&[
            SC_SUBSTITUTION,
            "unmask_failure",
            SC_ERROR_LOG,
            SC_ERROR_LOG_SEAL,
        ]) {
            self.require_reopened_guards(r, subsequent);
        }
        self.require_refused_resume(r, subsequent);
    }

    fn require_reopened_guards(&self, r: &Output, subsequent: &[String]) {
        let m = self.m;
        let reopened: &[&str] = if self.scenario.starts_with(SC_ERROR_LOG) {
            &[&m.issuer_unit, &m.collector_unit]
        } else {
            &[&m.issuer_unit]
        };
        m.require(
            with_prefix(subsequent, &["guard arm "]) == prefixed("guard arm ", reopened),
            "only reopened units acquire fresh admission guards",
            r,
        );
        if self.scenario == SC_ERROR_LOG_SEAL {
            m.require(
                !exists(self.in_hold("quiesced"))
                    && is_file(&self.guards[1])
                    && !is_symlink(&self.masks[1]),
                "incomplete protective seal does not reissue a receipt",
                r,
            );
        } else if self.scenario != SC_SUBSTITUTION {
            m.require(
                rd(self.in_hold("quiesced")) == GUARDED_HOLD,
                "protective stop outcomes confirmed",
                r,
            );
        }
        self.assert_new_manager_blocks();
    }

    fn require_refused_resume(&self, r: &Output, subsequent: &[String]) {
        let m = self.m;
        if self.scenario == SC_DATABASE_QUERY {
            m.require(
                !mutated(subsequent),
                "failed SQL before activation retains the hold",
                r,
            );
        }
        if !self.is(&[
            SC_FOREIGN_HOLD,
            "incomplete_hold",
            SC_ERROR_LOG_SEAL,
            SC_SUBSTITUTION,
        ]) {
            self.assert_held(r);
        }
        if self.is(&[
            "candidate_image_overlay_changed",
            "candidate_endpoint_overlay_changed",
        ]) {
            m.require(
                !mutated(subsequent) && rd(&self.overlay) == self.changed_overlay,
                "modified overlay refused without publishing or repairing it",
                r,
            );
        }
        if self.scenario.starts_with("capacity_") {
            m.require(
                !mutated(subsequent) && exists(self.in_release("previous/profile.json")),
                "capacity refusal preserves hold and recovery before effects",
                r,
            );
        }
        if !self.is(&[
            SC_SUBSTITUTION,
            SC_ERROR_LOG,
            "unmask_failure",
            SC_ERROR_LOG_SEAL,
        ]) {
            m.require(
                with_prefix(subsequent, &["systemctl restart ", "systemctl unmask "]).is_empty(),
                "validation fails before unmask or activation",
                r,
            );
        }
    }
}
