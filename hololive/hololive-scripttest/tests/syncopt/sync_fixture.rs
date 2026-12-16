use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hololive_scripttest::{Cmd, Harness, Output, executable, fails, path, read, succeeds};

pub const QUADLET_GENERATOR: &str = "/usr/libexec/podman/quadlet";

const SYNC_FAKES: &[(&str, &str)] = &[
    ("hostname", "echo hololive-seoul\n"),
    (
        "systemctl",
        r#"printf 'systemctl %s\n' "$*" >>"${SYNC_TEST_EVENTS:?}"
case "$1" in
  is-active) exit 3 ;;
  is-enabled) exit 1 ;;
  show)
    case "$*" in
      *--property=UnitPath*) echo /etc/systemd/system /run/systemd/system ;;
      *--property=NeedDaemonReload*) echo no ;;
      *--property=Names*) if [[ -e "${SYNC_TEST_EVENTS}.alias" ]]; then echo "$2 valkey-alias.service"; else echo "$2"; fi ;;
      *--property=DropInPaths*) if [[ -e "${SYNC_TEST_EVENTS}.alias-dropin" ]]; then echo /etc/systemd/system/valkey-alias.service.d/10-image.conf; fi ;;
      *--property=LoadState*)
        if [[ -e "${SYNC_TEST_EVENTS}.not-found" ]]; then echo not-found
        elif [[ -L /etc/systemd/system/$2 ]]; then echo masked
        else echo loaded; fi ;;
      *--property=FragmentPath*)
        if [[ -L /etc/systemd/system/$2 ]]; then echo "/etc/systemd/system/$2"
        elif [[ ! -e "${SYNC_TEST_EVENTS}.not-found" ]]; then echo "/run/systemd/generator/$2"; fi ;;
    esac
    ;;
esac
"#,
    ),
    (
        "chown",
        r#"printf 'chown %s\n' "$*" >>"${SYNC_TEST_EVENTS:?}"
"#,
    ),
    (
        "mv",
        r#"if [[ -f "$SYNC_TEST_EVENTS.fail-before" && "${!#}" == "$(<"$SYNC_TEST_EVENTS.fail-before")" ]]; then exit 92; fi
exec /usr/bin/mv "$@"
"#,
    ),
    (
        "podman",
        r#"[[ "$1 $2 $#" == "image exists 3" ]] || exit 64
! grep -qxF -- "$3" "$SYNC_TEST_EVENTS.image-missing" 2>/dev/null
"#,
    ),
    (
        "python3",
        r#"if [[ "$*" == '-I /opt/iris-stack/valkey-ha/stage.py selected hololive' ]]; then
  [[ ! -e "$SYNC_TEST_EVENTS.stage-denied" ]]
  exit $?
fi
exec /usr/bin/python3 "$@"
"#,
    ),
];

const FAKE_OWNERSHIP_VERIFIER: &str = r#"#!/usr/bin/env bash
printf 'verify %s\n' "$#" >>"${SYNC_TEST_EVENTS:?}"
printf 'verify-path %s\n' "$@" >>"${SYNC_TEST_EVENTS:?}"
if [[ -e "${SYNC_TEST_EVENTS}.ownership-denied" ]]; then
  denied="$(cat "${SYNC_TEST_EVENTS}.ownership-denied")"
  for path in "$@"; do [[ "$path" != "$denied" ]] || exit 1; done
fi
"#;

const SYNC_DRIVER: &str = r#"set -euo pipefail
host="$1"; repo="$2"; stubs="$3"; bootstrap="$4"
shift 4
mount --bind "${host}/etc-containers-systemd" /etc/containers/systemd
mount --bind "${host}/usr-local-libexec" /usr/local/libexec
mount --bind "${host}/etc-stack-secrets" /etc/stack-secrets
mount --bind "${host}/etc-systemd-system" /etc/systemd/system
mount --bind "${host}/etc-nftables.d" /etc/nftables.d
mount --bind "${host}/run" /run
mount --bind "${host}/run-lock" /run/lock
if [[ " $* " != *" --source-only "* ]]; then
  mount -t tmpfs -o mode=0755 tmpfs /opt
  mkdir -p /opt/iris-stack/valkey-ha
  : >/opt/iris-stack/valkey-ha/stage.py
fi
if [[ " $* " == *" --valkey-only "* ]]; then
  mkdir -p /opt/hololive-bot/compose
  mount --bind "$host/opt" /opt/hololive-bot/compose
  for directory in /usr/lib/systemd/system /usr/local/lib/systemd/system /usr/share/containers/systemd; do
    [[ ! -d $directory ]] || mount -t tmpfs -o mode=0755 tmpfs "$directory"
  done
fi
if [[ " $* " == *" --source-only "* ]]; then
  jail="$host/jail"
  mkdir -p "$jail"
  mount -t tmpfs -o mode=0755 tmpfs "$jail"
  mkdir -p "$jail"/{usr,dev,etc,proc,run,sys,tmp,var,opt,repo,stubs}
  for directory in dev etc proc run sys; do mount --rbind "/$directory" "$jail/$directory"; done
  for directory in bin sbin lib lib64 share libexec local/libexec; do
    mkdir -p "$jail/usr/$directory"
    mount --rbind "/usr/$directory" "$jail/usr/$directory"
  done
  chmod 0755 "$jail/usr" "$jail/usr/local"
  mount --bind "$repo" "$jail/repo"
  mount --bind "$stubs" "$jail/stubs"
  touch "$jail/bootstrap" "$jail/events"
  mount --bind "$bootstrap" "$jail/bootstrap"
  mount --bind "$host/events" "$jail/events"
  if [[ -f "$host/canary" ]]; then touch "$jail/canary"; mount --bind "$host/canary" "$jail/canary"; fi
  if [[ -e "$host/events.fail-before" ]]; then cp "$host/events.fail-before" "$jail/events.fail-before"; fi
  for directory in bin sbin lib lib64; do
    [[ -e "$jail/$directory" ]] || ln -s "usr/$directory" "$jail/$directory"
  done
  mount --bind "$host/opt" "$jail/opt"
  exec chroot "$jail" env PATH=/stubs:/usr/bin:/usr/sbin HOME=/tmp TMPDIR=/tmp SYNC_TEST_EVENTS=/events REPO_ROOT=/repo OPT_ROOT=/opt bash ./bootstrap "${@: -2}"
fi
exec "$@"
"#;

const REPO_PATHS: &[&str] = &[
    "scripts/deploy/lib/compose-env.sh",
    "scripts/deploy/quadlet-prestart.sh",
    "scripts/deploy/sync-opt-current.sh",
    "scripts/deploy/quadlet-redeploy-service.sh",
    "scripts/deploy/quadlet-rollback-service.sh",
    "scripts/deploy/lib/writer-drain-guard.py",
    "scripts/deploy/lib/worker-profile-pair.py",
    "scripts/deploy/lib/systemd-stop-guard.py",
    "scripts/deploy/lib/postgres-capacity.sh",
    "scripts/deploy/lib/nginx-image.sh",
    "scripts/ci/postgres-capacity-policy.tsv",
    "scripts/deploy/lib/admin-bind.sh",
    "scripts/deploy/lib/public-bind-mounts.sh",
    "scripts/deploy/lib/postgres-endpoint.sh",
    "scripts/deploy/lib/quadlet-environment.py",
    "scripts/deploy/lib/ap-host-native-window.sh",
    "scripts/deploy/lib/ap-host-native-window.py",
    "scripts/deploy/lib/source-revision.sh",
    "scripts/systemd/admin-dashboard-ingress-firewall.service",
    "scripts/systemd/admin-dashboard-ingress.nft",
    "verification/tla/AlarmDispatchClaim/COVERAGE.md",
    "verification/tla/CollectionJobLease/COVERAGE.md",
    "hololive/hololive-api/scripts/init-db",
    "hololive/hololive-api/src/db_migrate/queries/bootstrap_writer_admission.sql",
    "hololive/hololive-api/src/migration_runner/queries/lineage_head.sql",
    "deploy",
    "scripts/deploy/lib/collector-slots.sh",
    "scripts/deploy/lib/collector-slots.tsv",
];

const SYNC_IN_NAMESPACE: &str = r#": >"$1/events"
podman unshare unshare --mount bash -c "$SYNC_DRIVER" _ "$@""#;

const SNAPSHOT: &str = r#"cd "$1" && find etc-containers-systemd usr-local-libexec etc-systemd-system etc-nftables.d etc-stack-secrets run "$2" \
  -printf '%p %m %U:%G %i\n' -type f -printf '%p %T@ %C@\n' -exec sha256sum {} + | LC_ALL=C sort"#;

pub const UNITS_DO_NOT_GENERATE: &str =
    "staged Quadlet units do not generate; nothing was installed";

pub fn spawn<I, S>(h: &Harness, dir: Option<&Path>, name: &str, args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = Command::new(name);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    h.run(command, "")
}

#[track_caller]
pub fn run<I, S>(h: &Harness, dir: Option<&Path>, name: &str, args: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let out = spawn(h, dir, name, args);
    assert!(out.ok(), "{name}: {out}");
    out.combined().trim().to_owned()
}

pub fn commit(h: &Harness, repo: &Path, message: &str) {
    run(h, Some(repo), "git", ["add", "-A"]);
    run(
        h,
        Some(repo),
        "git",
        [
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            message,
        ],
    );
}

pub fn head(h: &Harness, repo: &Path) -> String {
    run(h, Some(repo), "git", ["rev-parse", "HEAD"])
}

pub fn short_head(h: &Harness, repo: &Path) -> String {
    run(h, Some(repo), "git", ["rev-parse", "--short", "HEAD"])
}

pub fn podman_chown(h: &Harness, owner: &str, path: &Path) {
    run(
        h,
        None,
        "podman",
        [
            OsStr::new("unshare"),
            OsStr::new("/usr/bin/chown"),
            OsStr::new(owner),
            path.as_os_str(),
        ],
    );
}

pub type AclEntry = (u16, u16, u32);

pub fn posix_acl(entries: &[AclEntry]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut acl = 2_u32.to_le_bytes().to_vec();
    for (tag, perm, id) in entries {
        acl.extend_from_slice(&tag.to_le_bytes());
        acl.extend_from_slice(&perm.to_le_bytes());
        acl.extend_from_slice(&id.to_le_bytes());
    }
    acl.iter()
        .flat_map(|byte| [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 0x0f)]])
        .map(char::from)
        .collect()
}

pub fn set_posix_acl(h: &Harness, path: &Path, entries: &[AclEntry]) -> Output {
    spawn(
        h,
        None,
        "python3",
        [
            OsStr::new("-I"),
            OsStr::new("-c"),
            OsStr::new(
                "import os, sys; os.setxattr(sys.argv[1], 'system.posix_acl_access', bytes.fromhex(sys.argv[2]))",
            ),
            path.as_os_str(),
            OsStr::new(&posix_acl(entries)),
        ],
    )
}

#[track_caller]
pub fn put(path: impl AsRef<Path>, text: impl AsRef<[u8]>) {
    let path = path.as_ref();
    mkdirs(&[path.parent().expect("file has a parent")]);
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
fn write_exec(path: &Path, body: &str) {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o755)
        .open(path)
        .and_then(|mut f| f.write_all(body.as_bytes()))
        .unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

#[track_caller]
pub fn append_file(path: impl AsRef<Path>, text: &str) {
    let path = path.as_ref();
    OpenOptions::new()
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .unwrap_or_else(|e| panic!("append {}: {e}", path.display()));
}

#[track_caller]
pub fn overwrite_text(path: impl AsRef<Path>, text: impl AsRef<[u8]>) {
    let path = path.as_ref();
    OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)
        .and_then(|mut f| f.write_all(text.as_ref()))
        .unwrap_or_else(|e| panic!("overwrite {}: {e}", path.display()));
}

#[track_caller]
pub fn overwrite(src: impl AsRef<Path>, dst: impl AsRef<Path>) {
    let src = src.as_ref();
    let data = fs::read(src).unwrap_or_else(|e| panic!("read {}: {e}", src.display()));
    overwrite_text(dst, data);
}

#[track_caller]
pub fn same_file(a: impl AsRef<Path>, b: impl AsRef<Path>) -> bool {
    read(a) == read(b)
}

#[track_caller]
pub fn mkdirs(paths: &[&Path]) {
    for path in paths {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(path)
            .unwrap_or_else(|e| panic!("mkdir {}: {e}", path.display()));
    }
}

#[track_caller]
pub fn remove_all(path: impl AsRef<Path>) {
    let path = path.as_ref();
    fs::remove_dir_all(path).unwrap_or_else(|e| panic!("remove {}: {e}", path.display()));
}

#[track_caller]
pub fn chmod(path: impl AsRef<Path>, mode: u32) {
    let path = path.as_ref();
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .unwrap_or_else(|e| panic!("chmod {}: {e}", path.display()));
}

#[track_caller]
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) {
    let (from, to) = (from.as_ref(), to.as_ref());
    fs::rename(from, to)
        .unwrap_or_else(|e| panic!("rename {} -> {}: {e}", from.display(), to.display()));
}

pub fn glob_prefix(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .map(|entry| entry.expect("read dir entry").path())
        .filter(|entry| {
            entry
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.starts_with(prefix))
        })
        .collect();
    found.sort();
    found
}

pub fn backups(host: &SyncHost, prefix: &str) -> Vec<PathBuf> {
    glob_prefix(&host.at("opt"), &format!("current.bak-{prefix}"))
}

#[derive(Clone)]
pub struct SyncHost(pub PathBuf);

impl SyncHost {
    pub fn at(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    pub fn installed(&self, name: &str) -> PathBuf {
        self.at(&format!("etc-containers-systemd/hololive-bot/{name}"))
    }

    pub fn compose(&self) -> PathBuf {
        self.at("etc-stack-secrets/hololive-bot/compose.env")
    }

    pub fn set_compose(&self, key: &str, value: &str) {
        let prefix = format!("{key}=");
        let mut text: String = read(self.compose())
            .split_inclusive('\n')
            .filter(|line| !line.starts_with(&prefix))
            .collect();
        if value != "-" {
            text.push_str(key);
            text.push('=');
            text.push_str(value);
            text.push('\n');
        }
        overwrite_text(self.compose(), text);
    }

    pub fn events(&self) -> String {
        read(self.at("events"))
    }

    pub fn has_event(&self, line: &str) -> bool {
        self.events().split('\n').any(|event| event == line)
    }

    pub fn snapshot(&self, h: &Harness, args: &[&str]) -> String {
        let opt = match args.first() {
            Some(&"--application-only" | &"--source-only") => "opt",
            _ => "opt/current",
        };
        let r = h.bash(&Cmd::new(SNAPSHOT).arg(&self.0).arg(opt));
        succeeds("snapshot", &r);
        r.stdout
    }

    pub const fn with<'a>(&'a self, repo: &'a Path, args: &'a [&'a str]) -> Run<'a> {
        Run {
            host: self,
            repo,
            opt_root: None,
            args,
        }
    }
}

pub struct Run<'a> {
    pub host: &'a SyncHost,
    pub repo: &'a Path,
    pub opt_root: Option<&'a Path>,
    pub args: &'a [&'a str],
}

impl<'a> Run<'a> {
    pub const fn opt_root(mut self, opt_root: &'a Path) -> Self {
        self.opt_root = Some(opt_root);
        self
    }
}

pub struct SyncEnv<'h> {
    pub h: &'h Harness,
    pub tmp: PathBuf,
    pub fakebin: PathBuf,
}

impl<'h> SyncEnv<'h> {
    pub fn new(h: &'h Harness) -> Self {
        assert!(
            fs::metadata(QUADLET_GENERATOR).is_ok_and(|m| m.permissions().mode() & 0o111 != 0),
            "quadlet generator missing: {QUADLET_GENERATOR}"
        );
        let probe = spawn(h, None, "podman", ["unshare", "unshare", "--mount", "true"]);
        assert!(
            probe.ok(),
            "rootless Podman user+mount namespace unavailable: {probe}"
        );
        let tmp = h.temp_dir();
        let e = Self {
            h,
            fakebin: tmp.join("fakebin"),
            tmp,
        };
        for (name, body) in SYNC_FAKES {
            executable(e.fakebin.join(name), body);
        }
        e
    }

    pub fn repo(&self, name: &str) -> PathBuf {
        let repo = self.tmp.join(name);
        for rel in REPO_PATHS {
            let dst = repo.join(rel);
            mkdirs(&[dst.parent().expect("repo path parent")]);
            run(
                self.h,
                None,
                "cp",
                [OsStr::new("-R"), path(rel).as_os_str(), dst.as_os_str()],
            );
        }
        append_file(repo.join("scripts/deploy/sync-opt-current.sh"), "\n");
        write_exec(
            &repo.join("scripts/deploy/verify-exec-tree-ownership.sh"),
            FAKE_OWNERSHIP_VERIFIER,
        );
        run(self.h, Some(&repo), "git", ["init", "-q"]);
        commit(self.h, &repo, "fixture");
        repo
    }

    pub fn clone_tree(&self, src: &Path, name: &str) -> PathBuf {
        let dst = self.tmp.join(name);
        run(
            self.h,
            None,
            "cp",
            [OsStr::new("-a"), src.as_os_str(), dst.as_os_str()],
        );
        dst
    }

    pub fn host(&self, name: &str, x_spaces: &str) -> SyncHost {
        let host = SyncHost(self.tmp.join(name));
        mkdirs(&[
            &host.at("etc-containers-systemd"),
            &host.at("usr-local-libexec"),
            &host.at("etc-stack-secrets/hololive-bot"),
            &host.at("etc-systemd-system"),
            &host.at("etc-nftables.d"),
            &host.at("run-lock"),
            &host.at("run/hololive-bot"),
            &host.at("run/lock"),
        ]);
        fs::DirBuilder::new()
            .mode(0o700)
            .create(host.at("run/mount"))
            .expect("mkdir run/mount");
        put(
            host.at("run/hololive-bot/marker"),
            "accepted runtime state\n",
        );
        put(
            host.installed("stale.container"),
            "[Container]\nContainerName=stale\nImage=localhost/stale:old\n",
        );
        put(
            host.installed("hololive-api.container.d/50-worker-profile.conf"),
            "[Container]\nLabel=io.hololive.test.worker-profile=1\n",
        );
        put(
            host.installed("hololive-alarm-worker.container.d/40-x-spaces.conf"),
            "# old\n[Container]\nEnvironment=X_SPACES_OLD=1\n",
        );
        put(host.at("opt/current/marker"), "old current\n");
        put(
            host.compose(),
            format!("VALKEY_BIND_IP=100.100.1.8\nHOLOLIVE_X_SPACES_ENABLED={x_spaces}\n"),
        );
        host
    }

    pub fn sync(&self, run: &Run<'_>) -> Output {
        let opt = match (run.opt_root, run.args.first()) {
            (Some(root), _) => root.display().to_string(),
            (None, Some(&"--source-only")) => "/opt".to_owned(),
            (None, Some(&"--valkey-only")) => "/opt/hololive-bot/compose".to_owned(),
            (None, _) => run.host.at("opt").display().to_string(),
        };
        let script = path("scripts/deploy/sync-opt-current.sh")
            .display()
            .to_string();
        let current_path = std::env::var("PATH").unwrap_or_default();
        self.h.bash(
            &Cmd::new(SYNC_IN_NAMESPACE)
                .arg(&run.host.0)
                .arg(run.repo)
                .arg(&self.fakebin)
                .arg(&script)
                .arg("env")
                .arg(format!("PATH={}:{current_path}", self.fakebin.display()))
                .arg(format!(
                    "SYNC_TEST_EVENTS={}",
                    run.host.at("events").display()
                ))
                .arg(format!("REPO_ROOT={}", run.repo.display()))
                .arg(format!("OPT_ROOT={opt}"))
                .arg("bash")
                .arg(&script)
                .args(run.args)
                .env("SYNC_DRIVER", SYNC_DRIVER),
        )
    }

    #[track_caller]
    pub fn syncs(&self, run: &Run<'_>, label: &str) {
        succeeds(label, &self.sync(run));
    }

    #[track_caller]
    pub fn rejects(&self, run: &Run<'_>, label: &str, expected: &str) {
        let host = run.host;
        let before = host.snapshot(self.h, run.args);
        let r = self.sync(run);
        fails(label, &r);
        assert!(
            host.snapshot(self.h, run.args) == before,
            "{label}: host state changed after a rejected dry-run"
        );
        assert!(
            !host.events().contains("daemon-reload"),
            "{label}: daemon-reload ran after a rejected dry-run"
        );
        assert!(
            r.combined().contains(expected),
            "{label}: rejection did not come from the expected check {expected:?}:\n{r}"
        );
        for prefix in [".staging-current.", ".quadlet-check."] {
            let left = glob_prefix(&host.at("opt"), prefix);
            assert!(
                left.is_empty(),
                "{label}: temporary staging directories were left behind: {left:?}"
            );
        }
    }
}
