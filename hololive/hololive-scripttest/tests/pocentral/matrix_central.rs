use std::fs;
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use hololive_scripttest::{Output, exists};

use super::central::{NEW_REVISION, OLD_REVISION, ROOTFS_MANIFEST, run};
use super::matrix::{
    GUARDED_HOLD, MatrixCase, OP_ROLLBACK, SC_ACTIVATION, SC_CANDIDATE_CHECK, SC_DATABASE_QUERY,
    SC_ROLLBACK_CROSS, SC_UNIT_NOT_STAGED, ST_FALSE, ST_NEW, ST_OLD, activates_previous, is_file,
    is_symlink, mutated, prefixed, rd, with_prefix, wr,
};

const MANAGER_CLIENT: &str = "import os,signal,socket,sys\nwith socket.socket(socket.AF_UNIX) as client:\n client.connect(sys.argv[1]); client.sendall(sys.argv[2].encode()); assert client.recv(32)==b'queued'\nos.kill(os.getpid(),signal.SIGKILL)\n";
const MANAGER_DEADLINE: Duration = Duration::from_secs(10);

struct Manager {
    serving: JoinHandle<()>,
    release: mpsc::Sender<()>,
}

impl Manager {
    fn alive(&self) -> bool {
        !self.serving.is_finished()
    }

    fn stop(self) {
        drop(self.release);
        self.serving.join().expect("manager exchange");
    }
}

fn accept_within(listener: &UnixListener, deadline: Instant) -> Option<UnixStream> {
    listener.set_nonblocking(true).expect("manager deadline");
    loop {
        match listener.accept() {
            Ok((client, _)) => {
                client.set_nonblocking(false).expect("manager client mode");
                return Some(client);
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return None,
        }
    }
}

fn serve_manager(listener: &UnixListener, job: &Path, release: &mpsc::Receiver<()>) {
    let Some(mut client) = accept_within(listener, Instant::now() + MANAGER_DEADLINE) else {
        return;
    };
    let mut buf = [0_u8; 256];
    let read = client.read(&mut buf);
    let received = read.as_ref().map_or(0, |n| *n);
    let recorded = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(job)
        .and_then(|mut file| file.write_all(&buf[..received]));
    let written = client.write_all(b"queued");
    drop(client);
    assert!(
        read.is_ok() && recorded.is_ok() && written.is_ok(),
        "manager exchange: {read:?} {recorded:?} {written:?}"
    );
    release.recv_timeout(MANAGER_DEADLINE).ok();
}

struct CentralRun {
    r: Output,
    calls: Vec<String>,
    changed: bool,
    restarts: Vec<String>,
    endpoint_blocked: bool,
}

impl MatrixCase<'_> {
    fn start_manager(&self) -> Manager {
        let listener = UnixListener::bind(self.p("manager.sock")).expect("listen manager socket");
        let job = PathBuf::from(self.p("manager-job"));
        let (release, released) = mpsc::channel();
        let serving = std::thread::spawn(move || serve_manager(&listener, &job, &released));
        wr(self.p("manager-client.py"), MANAGER_CLIENT);
        Manager { serving, release }
    }

    fn run_with_manager(&self) -> Output {
        let manager = self.start_manager();
        let r = run(&self.h, &self.body, Path::new(&self.state), &self.name);
        let manager_alive = manager.alive();
        manager.stop();
        self.require(
            manager_alive && is_file(self.p("manager-job")),
            "client exit does not settle manager job",
            &r,
        );
        r
    }

    pub fn run_central(&self) {
        let r = if self.name == "client_lost_pending" {
            self.run_with_manager()
        } else {
            run(&self.h, &self.body, Path::new(&self.state), &self.name)
        };
        self.require(r.exit_code == self.expect.status, "original status", &r);
        let calls = self.calls();
        let c = CentralRun {
            changed: mutated(&calls),
            restarts: with_prefix(&calls, &["systemctl restart "]),
            endpoint_blocked: self.name == "transition_error_log"
                || self.name == "transition_wrong_endpoint",
            calls,
            r,
        };
        if c.endpoint_blocked {
            self.require_endpoint_held(&c);
        }
        self.require_refusals_unchanged(&c);
        let expected_warning = c.endpoint_blocked
            || [
                "restore_failure",
                SC_ACTIVATION,
                "client_lost_pending",
                "manager_probe_failure",
            ]
            .contains(&self.name.as_str());
        self.require(
            c.r.stderr.contains("automatic restoration failed") == expected_warning,
            "restoration warning",
            &c.r,
        );
        self.require_central_outcome(&c);
        self.require_central_runtime(&c);
    }

    fn require_endpoint_held(&self, c: &CentralRun) {
        let r = &c.r;
        self.require(
            rd(self.p("collector.running")) == ST_FALSE && rd(self.p("issuer.running")) == ST_FALSE,
            "both services stopped",
            r,
        );
        self.require(
            is_symlink(self.p(&format!("system-units/{}", self.issuer_unit)))
                && is_symlink(self.p(&format!("system-units/{}", self.collector_unit)))
                && rd(self.p(&format!("po-{}.hold/quiesced", self.slot))) == GUARDED_HOLD,
            "prohibited restore keeps writers durably held",
            r,
        );
        self.require(
            exists(format!("{}/snapshot-complete", self.backup))
                && exists(format!("{}/collector.endpoint", self.backup)),
            "recovery records retained",
            r,
        );
        self.require(
            !activates_previous(&c.calls),
            "previous pair never activated",
            r,
        );
    }

    fn require_refusals_unchanged(&self, c: &CentralRun) {
        if [
            SC_ROLLBACK_CROSS,
            "rollback_masked_endpoint",
            "rollback_missing_endpoint",
        ]
        .contains(&self.name.as_str())
        {
            self.require(
                !c.changed,
                "manual cross-endpoint rollback has no runtime mutations",
                &c.r,
            );
        }
        if !self.name.starts_with("capacity_") && self.name != "rollback_capacity_exhausted" {
            return;
        }
        self.require(
            !c.changed,
            "capacity rejection has no runtime mutations",
            &c.r,
        );
        if self.is_rollback() {
            self.require(
                exists(format!("{}/profile.json", self.previous_pair))
                    && rd(self.unit_file()) == self.installed,
                "rollback recovery and installed unit retained",
                &c.r,
            );
        } else {
            self.require(
                !exists(&self.backup),
                "capacity rejected before snapshot",
                &c.r,
            );
        }
    }

    fn require_central_outcome(&self, c: &CentralRun) {
        let r = &c.r;
        let name = self.name.as_str();
        if name == "client_lost_pending" || name == "manager_probe_failure" {
            self.require_unknown_outcome(c);
        } else if [
            "missing_receipt",
            "collector_stopped",
            "inventory_failure",
            "unadmitted_deploy",
            "foreign_card_pair",
        ]
        .contains(&name)
        {
            self.require(
                !exists(&self.backup) && !c.changed,
                "no partial backup or runtime change",
                r,
            );
        } else if name == "rollback_stale" {
            self.require(
                !c.changed,
                "copied release receipt is not the active owner",
                r,
            );
        } else if self.is_check() {
            self.require(!c.changed, "check has no mutations", r);
            self.require(
                r.stdout.contains("completion verified") == (self.expect.status == 0),
                "completion output requires the candidate loaded profile",
                r,
            );
        } else if [
            SC_CANDIDATE_CHECK,
            "absent_candidate_check_failure",
            SC_ACTIVATION,
            SC_DATABASE_QUERY,
            SC_UNIT_NOT_STAGED,
        ]
        .contains(&name)
        {
            self.require(
                r.stderr.contains("install the staged") == (name == SC_UNIT_NOT_STAGED),
                "unstaged unit is named",
                r,
            );
            self.require_candidate_retained(c);
        }
    }

    fn require_unknown_outcome(&self, c: &CentralRun) {
        let r = &c.r;
        self.require(
            r.stderr.contains("outcome_unknown"),
            "pending/unknown outcome is explicit",
            r,
        );
        self.require(
            rd(format!("{}/cutover-outcome", self.backup)).trim() == "outcome_unknown",
            "outcome receipt retained",
            r,
        );
        self.require(
            !activates_previous(&c.calls),
            "no previous pair activation",
            r,
        );
        self.require(
            c.restarts.len() == 1,
            "no restoration restart while manager outcome is unknown",
            r,
        );
    }

    fn require_candidate_retained(&self, c: &CentralRun) {
        let r = &c.r;
        self.require(c.restarts.is_empty(), "no unit restart", r);
        self.require(
            rd(self.image_file(&format!("{}:prod", self.collector_image()))) == ST_OLD,
            "collector tag baseline",
            r,
        );
        self.require(
            exists(self.image_file(&format!("{}:prod", self.issuer_image())))
                != self.issuer_absent(),
            "issuer tag baseline",
            r,
        );
        self.require(rd(self.p("dropin")) == "initial", "drop-in unchanged", r);
        self.require(
            rd(self.image_file(&format!("{}:candidate", self.collector_image()))) == ST_NEW,
            "candidate retained for inspection",
            r,
        );
    }

    fn promoted(&self) -> bool {
        ["success", "absent_success", "transition_success"].contains(&self.name.as_str())
    }

    fn require_promoted(&self, c: &CentralRun) {
        let r = &c.r;
        self.require(
            c.restarts
                == prefixed(
                    "systemctl restart ",
                    &[&self.issuer_unit, &self.collector_unit],
                ),
            "issuer-first restart order",
            r,
        );
        self.require(
            c.calls.iter().any(|call| call == "lease-proof target") == (self.slot == "c"),
            "lease proof only on central",
            r,
        );
        self.require(
            rd(self.p("dropin")).trim() == "candidate",
            "candidate drop-in active",
            r,
        );
        self.require(
            self.source_revision(&format!("{}/{ROOTFS_MANIFEST}", self.live_po)) == NEW_REVISION,
            "issuer receipt promoted",
            r,
        );
        let position = |wanted: &str| c.calls.iter().position(|call| call == wanted);
        let reload = position("systemctl daemon-reload");
        let restart = position(&format!("systemctl restart {}", self.issuer_unit));
        self.require(
            reload
                .zip(restart)
                .is_some_and(|(reload, restart)| reload < restart),
            "drop-in reloaded before restart",
            r,
        );
    }

    fn require_restored(&self, c: &CentralRun) {
        let r = &c.r;
        self.require(
            rd(self.p("dropin")).trim() == "previous",
            "previous drop-in restored",
            r,
        );
        self.require(
            rd(self.image_file(&format!("{}:prod", self.collector_image()))) == ST_OLD
                && rd(self.image_file(&format!("{}:prod", self.issuer_image()))) == ST_OLD,
            "previous tags restored",
            r,
        );
        self.require(
            self.source_revision(&format!("{}/{ROOTFS_MANIFEST}", self.live_po)) == OLD_REVISION,
            "previous issuer receipt restored",
            r,
        );
    }

    fn require_rolled_back_unit(&self, c: &CentralRun) {
        let r = &c.r;
        let unit = format!(
            "{}.container",
            super::matrix::container(self.env.slots, self.slot)
        );
        self.require(
            rd(self.unit_file()) == self.previous,
            "previous base unit restored",
            r,
        );
        self.require(
            rd(format!("{}/rollback-replaced-{unit}", self.release_dir())) == self.installed,
            "replaced base unit retained",
            r,
        );
        self.require(
            c.calls.iter().any(|call| call == "systemctl daemon-reload"),
            "units reloaded",
            r,
        );
    }

    fn expected_runtimes(&self, c: &CentralRun) -> (&'static str, &'static str) {
        let collector = if c.endpoint_blocked {
            "absent"
        } else if self.is_check()
            || (self.is_rollback() && !self.expect.restored)
            || self.promoted()
        {
            ST_NEW
        } else {
            ST_OLD
        };
        let issuer = match self.name.as_str() {
            "restore_failure" | "manager_probe_failure" => ST_NEW,
            "absent_candidate_check_failure" => "absent",
            _ => collector,
        };
        (collector, issuer)
    }

    fn require_central_runtime(&self, c: &CentralRun) {
        let r = &c.r;
        if self.promoted() {
            self.require_promoted(c);
        }
        if self.expect.restored {
            self.require_restored(c);
        }
        if self.name == "restore_failure" {
            self.require(
                rd(self.p("collector.runtime")) == ST_OLD,
                "failed restore leaves the unrestarted collector",
                r,
            );
        }
        if self.name == OP_ROLLBACK {
            self.require_rolled_back_unit(c);
        }
        let (collector, issuer) = self.expected_runtimes(c);
        self.require(
            rd(self.p("collector.runtime")) == collector,
            "collector runtime",
            r,
        );
        self.require(rd(self.p("issuer.runtime")) == issuer, "issuer runtime", r);
    }
}
