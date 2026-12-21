use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hololive_scripttest::{Cmd, Harness, Output, executable, exists, path, read, succeeds};

use super::fakes::FAKES;

pub const INTERRUPTED_CLIENT: &str = "restart_client_interrupted";
pub const PAIR_CANDIDATE: &str = "candidate";
pub const PAIR_BASELINE: &str = "baseline";
pub const YES: &str = "true";
pub const NO: &str = "false";
pub const EPOCH_NEW: &str = "new";
pub const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";
pub const OTHER_REVISION: &str = "fedcba9876543210fedcba9876543210fedcba98";
pub const API: &str = "hololive-api";
pub const WORKER: &str = "hololive-alarm-worker";
pub const API_CANDIDATE: &str = "localhost/hololive-api:candidate";
pub const WORKER_IMAGE: &str = "localhost/hololive-alarm-worker:candidate";
pub const QUADLET_BIN: &str = "/usr/libexec/podman/quadlet";
pub const ORIGIN_DENIED: &str = "unsupported Quadlet/systemd override origin:";

pub fn api_hex() -> String {
    "a".repeat(64)
}

pub fn worker_hex() -> String {
    "b".repeat(64)
}

pub fn zeros(n: u32) -> String {
    format!("{n:064}")
}

macro_rules! case_tests {
    ($runner:path: $($reason:ident),+ $(,)?) => {
        $(
            #[test]
            fn $reason() {
                $runner(stringify!($reason));
            }
        )+
    };
}

pub(crate) use case_tests;

pub fn helper() -> String {
    path("scripts/deploy/quadlet-redeploy-service.sh")
        .display()
        .to_string()
}

pub fn rollback() -> String {
    path("scripts/deploy/quadlet-rollback-service.sh")
        .display()
        .to_string()
}

#[track_caller]
pub fn put(path: impl AsRef<Path>, text: impl AsRef<[u8]>) {
    let path = path.as_ref();
    let parent = path.parent().expect("file has a parent");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(parent)
        .unwrap_or_else(|e| panic!("mkdir {}: {e}", parent.display()));
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(path)
        .and_then(|mut f| f.write_all(text.as_ref()))
        .unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

#[track_caller]
pub fn append_text(path: impl AsRef<Path>, text: &str) {
    let path = path.as_ref();
    OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o644)
        .open(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .unwrap_or_else(|e| panic!("append {}: {e}", path.display()));
}

#[track_caller]
pub fn read_line(path: impl AsRef<Path>) -> String {
    let text = read(path);
    text.trim_suffix('\n').to_owned()
}

#[track_caller]
pub fn same_file(a: impl AsRef<Path>, b: impl AsRef<Path>) -> bool {
    read(a) == read(b)
}

pub fn spawn<I, S>(h: &Harness, program: &str, args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    h.run(command, "")
}

#[track_caller]
pub fn command<I, S>(h: &Harness, name: &str, args: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let out = spawn(h, name, args);
    assert!(out.ok(), "{name}: {out}");
}

#[track_caller]
pub fn grep_line(h: &Harness, pattern: &str, text: &str) -> Option<String> {
    let out = h.bash(&Cmd::new(r#"grep -E -m 1 -e "$1""#).arg(pattern).stdin(text));
    match out.exit_code {
        0 => Some(out.stdout.trim_end_matches('\n').to_owned()),
        1 => None,
        _ => panic!("grep -E {pattern:?}: {out}"),
    }
}

fn look_path(name: &str) -> PathBuf {
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(name))
        .find(|candidate| {
            fs::metadata(candidate)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .unwrap_or_else(|| panic!("{name} not found in PATH"))
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|entry| entry.expect("read dir entry").path())
        .collect();
    entries.sort();
    entries
}

pub fn glob_prefix(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    if !dir.is_dir() {
        return Vec::new();
    }
    sorted_entries(dir)
        .into_iter()
        .filter(|entry| {
            entry
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.starts_with(prefix))
        })
        .collect()
}

pub fn has_line(path: &Path, line: &str) -> bool {
    fs::read_to_string(path).is_ok_and(|data| {
        data.split_inclusive('\n')
            .any(|got| got.trim_suffix('\n') == line)
    })
}

pub fn is_dir(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_dir())
}

pub fn has_quadlet() -> bool {
    fs::metadata(QUADLET_BIN).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

pub fn quadlet_exec_start(h: &Harness, units: &Path, name: &str) -> Option<String> {
    let out = spawn(
        h,
        "env",
        [
            format!("QUADLET_UNIT_DIRS={}", units.display()),
            QUADLET_BIN.to_owned(),
            "-dryrun".to_owned(),
        ],
    );
    if !out.ok() {
        return None;
    }
    let needle = format!(" --name {name} ");
    out.stdout
        .split_inclusive('\n')
        .find(|line| line.starts_with("ExecStart=") && line.contains(&needle))
        .map(|line| line.trim_suffix('\n').to_owned())
}

pub fn copy_dir(h: &Harness, src: &Path, dst: &str) {
    command(
        h,
        "cp",
        [OsStr::new("-R"), src.as_os_str(), OsStr::new(dst)],
    );
}

fn shell_for(case_name: &str) -> Vec<&'static str> {
    if case_name == INTERRUPTED_CLIENT || case_name == "term_after_first_restart" {
        vec![
            "setsid",
            "--wait",
            "bash",
            "-c",
            "export FAKE_SIGNAL_OWNER=$$; exec bash \"$@\"",
            "bash",
        ]
    } else {
        vec!["bash"]
    }
}

pub struct DeployCase<'h> {
    pub h: &'h Harness,
    pub root: PathBuf,
    pub fakebin: PathBuf,
    python: PathBuf,
    pub coordinated: bool,
    pub server_epoch: String,
}

impl<'h> DeployCase<'h> {
    pub fn new(h: &'h Harness, service: &str, with_dropin: bool, api_revision: &str) -> Self {
        assert!(
            !rustix::process::getuid().is_root(),
            "run as a non-root user; the helpers refuse the test prefix as root"
        );
        let root = h.temp_dir();
        let c = Self {
            h,
            fakebin: root.join("fakebin"),
            root,
            python: look_path("python3"),
            coordinated: false,
            server_epoch: "old".to_owned(),
        };
        for (name, body) in FAKES {
            executable(c.fakebin.join(name), body);
        }
        put(
            c.at("opt/hololive-bot/compose/current/.source-revision"),
            format!("{REVISION}\n"),
        );
        c.install_units(service, with_dropin);
        c.install_state(service, api_revision);
        c
    }

    fn install_units(&self, service: &str, with_dropin: bool) {
        let units: Vec<PathBuf> = sorted_entries(&path("deploy/quadlet/hololive-bot"))
            .into_iter()
            .filter(|unit| unit.extension() == Some(OsStr::new("container")))
            .collect();
        assert!(!units.is_empty(), "units: no container units");
        for unit in units {
            let name = unit.file_name().and_then(OsStr::to_str).expect("unit name");
            put(self.quadlet(name), read(&unit));
        }
        put(self.compose(), "VALKEY_BIND_IP=100.100.1.8\n");
        put(
            self.at("etc/stack-secrets/hololive-bot/certs/postgres-ca.pem"),
            "-----BEGIN CERTIFICATE-----\nfixture\n-----END CERTIFICATE-----\n",
        );
        if with_dropin {
            put(self.drop_in(service), "pair=baseline\n");
        }
        for dir in ["etc/systemd/system", "state/images"] {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o755)
                .create(self.at(dir))
                .unwrap_or_else(|e| panic!("mkdir {dir}: {e}"));
        }
    }

    fn install_state(&self, service: &str, api_revision: &str) {
        self.add_image("previous-image", &zeros(8), (service, REVISION));
        append_text(
            self.at(&format!("state/images/sha256_{}", zeros(8))),
            "schema=text-file-v1\ntemplate=minijinja-v1\n",
        );
        if service == API {
            append_text(
                self.at(&format!("state/images/sha256_{}", zeros(8))),
                "media=blob-v1\n",
            );
        }
        self.add_image(API_CANDIDATE, &api_hex(), (API, api_revision));
        self.add_image(WORKER_IMAGE, &worker_hex(), (WORKER, REVISION));
        for (name, value) in [
            ("active", YES),
            ("pg-started", "1794960062300000000"),
            (
                "running-endpoint",
                "POSTGRES_HOST=holo-postgres\nPOSTGRES_PORT=5432",
            ),
            ("nrestarts", "3"),
            ("runtime", PAIR_BASELINE),
        ] {
            put(self.state(name), format!("{value}\n"));
        }
        put(self.state("calls"), "");
    }

    pub fn coordinated(h: &'h Harness) -> Self {
        let mut c = Self::new(h, API, true, REVISION);
        c.coordinated = true;
        for service in [API, WORKER] {
            let generation = if service == API { 7 } else { 1 };
            for (name, value) in [
                ("active", YES.to_owned()),
                ("loadstate", "loaded".to_owned()),
                ("mask_scope", "generated".to_owned()),
                ("conmonpid", "42".to_owned()),
                ("nrestarts", "3".to_owned()),
                ("runtime", PAIR_BASELINE.to_owned()),
                ("invocation", format!("{generation:032}")),
                ("cid", zeros(generation)),
            ] {
                put(c.state(&format!("{service}/{name}")), format!("{value}\n"));
            }
            put(c.drop_in(service), "pair=baseline\n");
        }
        c
    }

    pub fn at(&self, rel: &str) -> PathBuf {
        self.root.join(rel.trim_end_matches('/'))
    }

    pub fn state(&self, rel: &str) -> PathBuf {
        self.at(&format!("state/{rel}"))
    }

    pub fn quadlet(&self, rel: &str) -> PathBuf {
        self.at(&format!("etc/containers/systemd/hololive-bot/{rel}"))
    }

    pub fn drop_in(&self, service: &str) -> PathBuf {
        self.quadlet(&format!("{service}.container.d/50-worker-profile.conf"))
    }

    pub fn compose(&self) -> PathBuf {
        self.at("etc/stack-secrets/hololive-bot/compose.env")
    }

    pub fn current(&self, rel: &str) -> PathBuf {
        self.at(&format!("opt/hololive-bot/compose/current/{rel}"))
    }

    fn add_image(&self, reference: &str, hex: &str, (title, rev): (&str, &str)) {
        for name in [reference.to_owned(), format!("sha256:{hex}")] {
            let key = name.replace(['/', ':'], "_");
            put(
                self.state(&format!("images/{key}")),
                format!("id={hex}\nplatform=linux/arm64\ntitle={title}\nrevision={rev}\n"),
            );
        }
    }

    pub fn run(&self, case_name: &str, candidate_hex: &str, command: &[&str]) -> Output {
        let deploy_root = fs::canonicalize(self.current(""))
            .unwrap_or_else(|e| panic!("resolve deploy root: {e}"));
        let coordinated = if self.coordinated { YES } else { NO };
        self.h.bash(
            &Cmd::new("exec \"$@\"")
                .args(shell_for(case_name))
                .args(command)
                .bin(&self.fakebin)
                .env("HOLOLIVE_QUADLET_TEST_ROOT", &self.root)
                .env("FAKE_STATE", self.at("state"))
                .env("FAKE_CASE", case_name)
                .env(
                    "FAKE_PAIR_TOOL",
                    path("scripts/deploy/lib/worker-profile-pair.py"),
                )
                .env(
                    "FAKE_STAGE_PAIR_TOOL",
                    self.at(&format!(
                        "opt/hololive-bot/compose/staged/{REVISION}/scripts/deploy/lib/worker-profile-pair.py"
                    )),
                )
                .env("FAKE_REAL_PYTHON3", &self.python)
                .env("FAKE_QUADLET_DIR", self.quadlet(""))
                .env("FAKE_FENCE_DIR", self.at("var/lib/hololive-postgres-fence"))
                .env("FAKE_DEPLOY_ROOT", deploy_root)
                .env("FAKE_CANDIDATE_ID", format!("sha256:{candidate_hex}"))
                .env("FAKE_COORDINATED", coordinated)
                .env("FAKE_SERVER_EPOCH", &self.server_epoch)
                .env("FAKE_API_ID", format!("sha256:{}", api_hex()))
                .env("FAKE_WORKER_ID", format!("sha256:{}", worker_hex())),
        )
    }

    pub fn deploy(&self, case_name: &str) -> Output {
        self.run(case_name, &api_hex(), &[&helper(), API, API_CANDIDATE])
    }

    pub fn quiesce_with(&self, case_name: &str) -> Output {
        self.run(
            case_name,
            &api_hex(),
            &[&helper(), "--quiesce", API_CANDIDATE, WORKER_IMAGE],
        )
    }

    pub fn resume(&self, case_name: &str, api_release: &Path, worker_release: &Path) -> Output {
        self.run(
            case_name,
            &api_hex(),
            &[
                &helper(),
                "--resume",
                &api_release.display().to_string(),
                &worker_release.display().to_string(),
            ],
        )
    }

    pub fn rollback_release(&self, case_name: &str, release: &Path, mode: &str) -> Output {
        self.run(
            case_name,
            &api_hex(),
            &[&rollback(), &release.display().to_string(), mode],
        )
    }

    pub fn calls(&self) -> Vec<String> {
        let text = read(self.state("calls"));
        text.trim_suffix('\n')
            .split('\n')
            .map(str::to_owned)
            .collect()
    }

    pub fn clear_calls(&self) {
        put(self.state("calls"), "");
    }

    #[track_caller]
    pub fn assert_order(&self, label: &str, expected: &[&str]) {
        let calls = self.calls();
        let mut next = 0;
        for want in expected {
            let Some(found) = calls[next..].iter().position(|call| call == want) else {
                panic!(
                    "{label}: missing or out of order: {want}\ncalls:\n{}",
                    calls.join("\n")
                );
            };
            next += found + 1;
        }
    }

    #[track_caller]
    pub fn assert_no_call(&self, label: &str, pattern: &str) {
        if let Some(call) = grep_line(self.h, pattern, &self.calls().join("\n")) {
            panic!("{label}: unexpected call matching {pattern}: {call}");
        }
    }

    pub fn count_calls(&self, line: &str) -> usize {
        self.calls().iter().filter(|call| *call == line).count()
    }

    pub fn installed_pair(&self, service: &str) -> String {
        read(self.drop_in(service))
            .split_inclusive('\n')
            .find_map(|line| {
                line.trim_suffix('\n')
                    .strip_prefix("pair=")
                    .map(str::to_owned)
            })
            .unwrap_or_default()
    }

    pub fn releases(&self) -> Vec<PathBuf> {
        sorted_entries(&self.current("artifacts/worker-profile/releases"))
            .into_iter()
            .filter(|entry| fs::symlink_metadata(entry).is_ok_and(|m| m.is_dir()))
            .collect()
    }

    #[track_caller]
    pub fn release(&self) -> PathBuf {
        let dirs = self.releases();
        let [dir] = dirs.as_slice() else {
            panic!("want one release, got {dirs:?}");
        };
        dir.clone()
    }

    pub fn coordinated_release(&self, service: &str) -> PathBuf {
        glob_prefix(&self.current("artifacts/worker-profile/releases"), "")
            .into_iter()
            .find(|candidate| {
                fs::read_to_string(candidate.join("service"))
                    .is_ok_and(|data| data.trim() == service)
            })
            .unwrap_or_default()
    }

    #[track_caller]
    pub fn assert_output(&self, r: &Output, pattern: &str) {
        assert!(
            grep_line(self.h, pattern, &r.combined()).is_some(),
            "output does not match {pattern:?}:\n{r}"
        );
    }

    #[track_caller]
    pub fn assert_held_pair(&self) {
        for service in [API, WORKER] {
            assert!(
                read_line(self.state(&format!("{service}/active"))) == NO
                    && read_line(self.state(&format!("{service}/loadstate"))) == "masked",
                "coordinated failure released the stopped peer {service}"
            );
        }
    }

    #[track_caller]
    pub fn quiesce(&mut self) -> (PathBuf, PathBuf) {
        self.server_epoch = "old".to_owned();
        succeeds("coordinated quiescence", &self.quiesce_with("success"));
        self.assert_held_pair();
        assert!(
            !exists(self.state("migrated-with")),
            "quiescence ran a migration before the peer cutover"
        );
        assert!(
            !exists(self.state("unguarded-stop")),
            "a writer stopped without a start guard or its own stop command"
        );
        (
            self.coordinated_release(API),
            self.coordinated_release(WORKER),
        )
    }

    #[track_caller]
    pub fn assert_candidate_pair_running(&self) {
        for service in [API, WORKER] {
            assert!(
                read_line(self.state(&format!("{service}/active"))) == YES
                    && read_line(self.state(&format!("{service}/loadstate"))) == "loaded"
                    && read_line(self.state(&format!("{service}/runtime"))) == PAIR_CANDIDATE,
                "coordinated resume did not start the complete candidate pair"
            );
        }
        assert!(
            !exists(self.state("unsafe-start")) && !exists(self.state("unsafe-migration")),
            "a live old peer crossed the coordinated activation boundary"
        );
        assert_eq!(
            read_line(self.state("migrated-with")),
            format!("sha256:{}", api_hex()),
            "coordinated resume did not use its API image for migration"
        );
    }

    pub fn hold_lock(&self) -> File {
        let path = self.at("run/lock/hololive-quadlet-redeploy.lock");
        put(&path, "");
        let lock = OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap_or_else(|e| panic!("open lock: {e}"));
        lock.lock().unwrap_or_else(|e| panic!("flock: {e}"));
        lock
    }
}
