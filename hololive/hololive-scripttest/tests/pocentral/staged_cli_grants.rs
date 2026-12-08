use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use hololive_scripttest::{Output, exists, mode as file_mode, path, read, remove, symlink, write};

use super::central::{
    CHANGE, COLLECTOR_MANIFEST, MODE_PREFLIGHT, MODE_QUIESCE, MODE_RESUME, NEW_REVISION, OLD_ID,
    OLD_REVISION, between, load, require, run, slot_field,
};
use super::fixture::STAGED_ENTRY;
use super::matrix::now_unix;
use super::staged_cli::{
    COORDINATOR_FILES, GrantSpec, ORIGIN_DIGEST, OWNER_WINDOW, StagedCli, TOOL_REVISION,
    TRANSPORT_LIST, VERIFY_PAIR_ANCHOR, W2_ISSUER, lines, sources_with_version,
};
use super::transfer::{copy_file, digest, sums};

impl StagedCli {
    pub fn lost_transport_blocks_retry(&self) {
        let lost_window = "f".repeat(32);
        let lost_change = "20261002T000000Z";
        let lost_prefix = format!("window_id={lost_window}\nstage_id={lost_change}\n");
        self.stage_receipt(lost_change, &self.seal);
        write(self.path("lost-reply"), "");
        let lost_grant = |mode| GrantSpec {
            mode,
            window: lost_window.clone(),
            stage: lost_change,
            ..GrantSpec::default()
        };
        self.grant(&lost_grant(MODE_QUIESCE));
        let unknown = self.run(&lost_prefix, MODE_QUIESCE);
        require(
            unknown.exit_code == 255
                && exists(self.path("calls"))
                && !exists(self.path(&format!("b.{lost_window}.quiesce.finished"))),
            "no completed phase on lost transport",
            &unknown,
        );
        remove(self.path("calls"));
        remove(self.path("lost-reply"));
        for mode in [MODE_PREFLIGHT, MODE_QUIESCE, MODE_RESUME] {
            let grant_mode = if mode == MODE_PREFLIGHT {
                MODE_QUIESCE
            } else {
                mode
            };
            self.grant(&lost_grant(grant_mode));
            self.no_ssh(
                &self.run(&lost_prefix, mode),
                &format!("unknown outcome permits neither replay nor resume ({mode})"),
            );
        }
        for mode in [MODE_PREFLIGHT, MODE_QUIESCE] {
            self.grant(&GrantSpec {
                mode: MODE_QUIESCE,
                stage: lost_change,
                ..GrantSpec::default()
            });
            self.no_ssh(
                &self.run(&format!("stage_id={lost_change}\n"), mode),
                &format!("a different window cannot retry unknown stage effects ({mode})"),
            );
        }
    }

    fn expected_call(&self, mode: &str) -> String {
        let remote = slot_field(&load().slots, "b", "root");
        [
            "iris-seoul sudo -n bash -s -- b",
            mode,
            &format!("{remote}/po-staging-{CHANGE}"),
            &format!("{remote}/backups/staged-po-b-{CHANGE}"),
            NEW_REVISION,
            "19.2.1",
            &self.seal,
            OWNER_WINDOW,
            OLD_REVISION,
            OLD_ID,
            W2_ISSUER,
            ORIGIN_DIGEST,
            &self.consumed.to_string(),
            TOOL_REVISION,
        ]
        .join(" ")
    }

    fn retained_resume_grant(&self) -> PathBuf {
        self.path(&format!("b.{OWNER_WINDOW}.resume-grant"))
    }

    pub fn consumes_each_grant_once(&mut self) -> String {
        let accepted = read(self.path("c.accepted"));
        self.grant_mode(MODE_RESUME);
        remove(self.path("c.accepted"));
        self.no_ssh(
            &self.run("", MODE_RESUME),
            "resume requires the accepted c pair",
        );
        self.consumed = now_unix() + 4500;
        let mut expected = String::new();
        for mode in [MODE_QUIESCE, MODE_RESUME] {
            if mode == MODE_RESUME {
                write(self.path("c.accepted"), &accepted);
                remove(self.path("prepared-resume-grant"));
                copy_file(self.retained_resume_grant(), self.path("b.current-grant"));
            } else {
                self.grant_expiring(mode, self.consumed);
            }
            let r = self.run("", mode);
            expected = self.expected_call(mode);
            require(
                r.exit_code == 0 && lines(self.path("calls")) == [expected.clone()],
                "coordinator revision stays distinct; only already-staged accepted candidate addresses the writer",
                &r,
            );
            remove(self.path("calls"));
            require(
                !exists(self.path("b.current-grant")),
                "grant slot vacated for independent no-replace issuance",
                &r,
            );
            self.republish_consumed_grant(mode, &r);
            let replay = self.run("", mode);
            require(
                replay.exit_code != 0
                    && !exists(self.path("calls"))
                    && replay.stderr.contains("was already requested"),
                "the same consumed phase grant cannot be replayed",
                &replay,
            );
        }
        expected
    }

    fn republish_consumed_grant(&self, mode: &'static str, r: &Output) {
        let retained = self.retained_resume_grant();
        if mode == MODE_QUIESCE {
            require(
                file_mode(&retained) == 0o100_600
                    && Self::nlink(&retained) == 1
                    && read(&retained) == read(self.path("prepared-resume-grant")),
                "quiesce keeps the verified resume grant for step 5",
                r,
            );
            self.grant_expiring(mode, self.consumed);
        } else {
            copy_file(&retained, self.path("b.current-grant"));
        }
    }

    pub fn rollback_needs_its_own_approval(&self, expected: &str) {
        let checked = self.run("deploy_approval=false\n", "check");
        require(
            checked.exit_code == 0
                && lines(self.path("calls")) == [expected.replacen(" b resume ", " b check ", 1)],
            "pinned completion takes no writer grant",
            &checked,
        );
        remove(self.path("calls"));
        self.grant_expiring("rollback", self.consumed);
        self.no_ssh(
            &self.run("", "rollback"),
            "rollback requires its own approval",
        );
        let remote_tool = self.tool.join("scripts/deploy/lib/po-central-remote.sh");
        let original = read(&remote_tool);
        for op in ["check", "rollback"] {
            write(&remote_tool, format!("{original}\n"));
            self.no_ssh(
                &self.run("rollback_approval=true\n", op),
                &format!("{op} refuses changed remote tool"),
            );
            write(&remote_tool, &original);
        }
        let authorized = self.run(
            "rollback_approval=true\ndeploy_approval=false\n",
            "rollback",
        );
        require(
            authorized.exit_code == 0
                && lines(self.path("calls"))
                    == [expected.replacen(" b resume ", " b rollback ", 1)],
            "original tool executes separately granted rollback",
            &authorized,
        );
        remove(self.path("calls"));
    }

    #[track_caller]
    fn judge(&self, seal: &str, message: &str, valid: bool) {
        let verify = format!(
            "{}bash \"$state/candidate/scripts/deploy/po-central-cutover.sh\" c verify-pair \"$state/arm64\" \"$2\"\n",
            between(STAGED_ENTRY, "", VERIFY_PAIR_ANCHOR)
        );
        let r = run(&self.h, &verify, &self.state, seal);
        require(
            (r.exit_code == 0) == valid && !exists(self.path("calls")),
            &format!("{message} is judged before any stop without SSH"),
            &r,
        );
    }

    fn damage_archive(&self, label: &str, damaged: &str, original: &str) {
        let target = self.archive.join(damaged);
        if label.starts_with("symlinked") {
            let elsewhere = self.path(&format!("elsewhere/{damaged}"));
            write(&elsewhere, original);
            remove(&target);
            symlink(&elsewhere, &target);
        } else if damaged == "image.tar" {
            write(&target, &original[..original.len() - 1]);
        } else if !damaged.is_empty() {
            remove(&target);
        }
    }

    pub fn verify_pair_judges_before_any_stop(&self) {
        for name in COORDINATOR_FILES {
            copy_file(path(name), self.candidate.join(name));
        }
        let foreign = "d".repeat(64);
        for (label, damaged, seal) in [
            ("verified pair", "", self.seal.as_str()),
            ("foreign seal", "", foreign.as_str()),
            ("truncated issuer archive", "image.tar", self.seal.as_str()),
            (
                "missing collector archive",
                "collector-image.tar",
                self.seal.as_str(),
            ),
            ("symlinked issuer archive", "image.tar", self.seal.as_str()),
            (
                "symlinked collector manifest",
                COLLECTOR_MANIFEST,
                self.seal.as_str(),
            ),
        ] {
            let target = self.archive.join(damaged);
            let original = if damaged.is_empty() {
                String::new()
            } else {
                read(&target)
            };
            self.damage_archive(label, damaged, &original);
            self.judge(seal, label, label == "verified pair");
            if !damaged.is_empty() {
                remove_if_present(&target);
                write(&target, &original);
            }
        }
        self.judge_changed_version_and_checksum_line();
    }

    fn judge_changed_version_and_checksum_line(&self) {
        let sources = self.archive.join("source-files.sha256");
        let good_version = read(&self.version_file);
        let (good_sources, good_transport) = (read(&sources), read(self.transport()));
        write(&self.version_file, "19.2.1+meta\n");
        write(&sources, sums(&self.candidate, &sources_with_version()));
        write(self.transport(), sums(&self.archive, &TRANSPORT_LIST));
        self.judge(
            &digest(self.transport()),
            "a VERSION that quiesce rejects",
            false,
        );
        write(&self.version_file, good_version);
        write(&sources, good_sources);
        write(self.transport(), &good_transport);

        let issuer_sum = self.archive.join("image.tar.sha256");
        let good_issuer_sum = read(&issuer_sum);
        write(
            &issuer_sum,
            good_issuer_sum.replace("  image.tar", "  ./image.tar"),
        );
        write(self.transport(), sums(&self.archive, &TRANSPORT_LIST));
        self.judge(
            &digest(self.transport()),
            "a checksum line the remote rejects",
            false,
        );
        write(&issuer_sum, good_issuer_sum);
        write(self.transport(), good_transport);
    }
}

fn remove_if_present(target: &Path) {
    match fs::remove_file(target) {
        Err(err) if err.kind() != ErrorKind::NotFound => {
            panic!("remove {}: {err}", target.display())
        }
        _ => {}
    }
}
