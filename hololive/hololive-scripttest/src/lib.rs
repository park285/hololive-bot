#![expect(
    clippy::disallowed_types,
    reason = "the script test harness runs repository shell scripts and their fakes"
)]

use std::fmt;
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
    symlink as unix_symlink,
};
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use rustix::process::{Pid, Signal, kill_process};
use tempfile::TempDir;

#[derive(Debug, Clone, Default)]
pub struct Cmd {
    pub script: String,
    pub args: Vec<String>,
    pub env: Vec<String>,
    pub dir: Option<PathBuf>,
    pub stdin: String,
    pub bin: Option<PathBuf>,
}

impl Cmd {
    pub fn new(script: impl Into<String>) -> Self {
        Self {
            script: script.into(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn arg(mut self, arg: impl AsRef<std::ffi::OsStr>) -> Self {
        self.args.push(arg.as_ref().to_string_lossy().into_owned());
        self
    }

    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        self.args.extend(
            args.into_iter()
                .map(|a| a.as_ref().to_string_lossy().into_owned()),
        );
        self
    }

    #[must_use]
    pub fn env(mut self, key: &str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        self.env
            .push(format!("{key}={}", value.as_ref().to_string_lossy()));
        self
    }

    #[must_use]
    pub fn envs<I, S>(mut self, pairs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.env.extend(pairs.into_iter().map(Into::into));
        self
    }

    #[must_use]
    pub fn dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dir = Some(dir.into());
        self
    }

    #[must_use]
    pub fn stdin(mut self, stdin: impl Into<String>) -> Self {
        self.stdin = stdin.into();
        self
    }

    #[must_use]
    pub fn bin(mut self, bin: impl Into<PathBuf>) -> Self {
        self.bin = Some(bin.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

impl Output {
    pub const fn ok(&self) -> bool {
        self.exit_code == 0
    }

    pub fn combined(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }
}

impl fmt::Display for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "exit {}\nstdout:\n{}\nstderr:\n{}",
            self.exit_code, self.stdout, self.stderr
        )
    }
}

pub struct Harness {
    temp: TempDir,
    next_dir: AtomicUsize,
    groups: Mutex<Vec<i32>>,
    cleanups: Mutex<Vec<Cmd>>,
}

impl Default for Harness {
    fn default() -> Self {
        Self::new()
    }
}

impl Harness {
    pub fn new() -> Self {
        Self {
            temp: TempDir::with_prefix("hololive-scripttest-").expect("create test temp dir"),
            next_dir: AtomicUsize::new(0),
            groups: Mutex::new(Vec::new()),
            cleanups: Mutex::new(Vec::new()),
        }
    }

    pub fn temp_dir(&self) -> PathBuf {
        let n = self.next_dir.fetch_add(1, Ordering::Relaxed);
        let dir = self.temp.path().join(format!("{n:03}"));
        fs::create_dir(&dir).expect("create test temp subdir");
        dir
    }

    pub fn bash(&self, cmd: &Cmd) -> Output {
        let mut command = Command::new("setsid");
        command
            .arg("bash")
            .arg("-c")
            .arg(format!("set -euo pipefail\n{}", cmd.script))
            .arg("bash")
            .args(&cmd.args)
            .env("SCRIPTTEST_ROOT", root())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &cmd.dir {
            command.current_dir(dir);
        }
        if let Some(bin) = &cmd.bin {
            command.env("PATH", prepend_path(bin));
        }
        for pair in &cmd.env {
            let (key, value) = pair.split_once('=').expect("env entry is KEY=VALUE");
            command.env(key, value);
        }
        self.run(command, &cmd.stdin)
    }

    pub fn run(&self, mut command: Command, stdin: &str) -> Output {
        let mut child = command.spawn().expect("start bash");
        self.track_group(child.id());
        if let Some(mut input) = child.stdin.take() {
            match input.write_all(stdin.as_bytes()) {
                Err(err) if err.kind() != ErrorKind::BrokenPipe => panic!("write stdin: {err}"),
                _ => {}
            }
        }
        let output = child.wait_with_output().expect("wait for bash");
        Output {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output
                .status
                .code()
                .unwrap_or_else(|| -output.status.signal().unwrap_or(1)),
        }
    }

    pub fn track_group(&self, leader: u32) {
        let pgid = i32::try_from(leader).expect("pid fits in i32");
        self.groups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(pgid);
    }

    pub fn cleanup_bash(&self, cmd: Cmd) {
        self.cleanups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(cmd);
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let cleanups = std::mem::take(
            self.cleanups
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let mut failures = Vec::new();
        for cmd in cleanups.iter().rev() {
            let out = self.bash(cmd);
            if !out.ok() {
                failures.push(format!("cleanup: {out}"));
            }
        }
        let groups = std::mem::take(
            self.groups
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner),
        );
        kill_groups(&groups);
        assert!(
            failures.is_empty() || std::thread::panicking(),
            "{}",
            failures.join("\n")
        );
    }
}

fn kill_groups(groups: &[i32]) {
    let Ok(entries) = fs::read_dir("/proc") else {
        return;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i32>().ok())
        else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some(rest) = stat.rsplit_once(')').map(|(_, rest)| rest) else {
            continue;
        };
        let ids: Vec<i32> = rest
            .split_whitespace()
            .skip(2)
            .take(2)
            .filter_map(|f| f.parse().ok())
            .collect();
        if ids.iter().any(|id| groups.contains(id))
            && let Some(pid) = Pid::from_raw(pid)
        {
            kill_process(pid, Signal::KILL).ok();
        }
    }
}

fn prepend_path(bin: &Path) -> String {
    let current = std::env::var("PATH").unwrap_or_default();
    format!("{}:{current}", bin.display())
}

pub fn root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .expect("locate repository root")
    })
}

pub fn path(rel: &str) -> PathBuf {
    root().join(rel)
}

#[track_caller]
pub fn succeeds(label: &str, out: &Output) {
    assert!(out.ok(), "{label}: want success, got {out}");
}

#[track_caller]
pub fn fails(label: &str, out: &Output) {
    assert!(
        !matches!(out.exit_code, 0 | 126 | 127),
        "{label}: want a rejection, got {out}"
    );
}

#[track_caller]
pub fn skip(reason: &str) {
    assert!(
        std::env::var_os("SCRIPTTEST_FORBID_SKIP").is_none(),
        "unexpected skip: {reason}"
    );
    eprintln!("skip: {reason}");
}

#[track_caller]
pub fn write(path: impl AsRef<Path>, content: impl AsRef<[u8]>) {
    let path = path.as_ref();
    let parent = path.parent().expect("file has a parent");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .unwrap_or_else(|e| panic!("create parent of {}: {e}", path.display()));
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(content.as_ref()))
        .unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

#[track_caller]
pub fn executable(path: impl AsRef<Path>, body: &str) {
    let path = path.as_ref();
    write(path, format!("#!{}\n{body}", bash_path().display()));
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .unwrap_or_else(|e| panic!("chmod {}: {e}", path.display()));
}

pub fn bash_path() -> &'static Path {
    static BASH: OnceLock<PathBuf> = OnceLock::new();
    BASH.get_or_init(|| {
        std::env::var_os("PATH")
            .iter()
            .flat_map(std::env::split_paths)
            .map(|dir| dir.join("bash"))
            .find(|candidate| candidate.is_file())
            .expect("locate bash")
    })
}

#[track_caller]
pub fn read(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[track_caller]
pub fn mode(path: impl AsRef<Path>) -> u32 {
    let path = path.as_ref();
    fs::symlink_metadata(path)
        .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()))
        .mode()
}

#[track_caller]
pub fn perm(path: impl AsRef<Path>) -> u32 {
    mode(path) & 0o7777
}

#[track_caller]
pub fn symlink(target: impl AsRef<Path>, path: impl AsRef<Path>) {
    let (target, path) = (target.as_ref(), path.as_ref());
    unix_symlink(target, path)
        .unwrap_or_else(|e| panic!("symlink {} -> {}: {e}", path.display(), target.display()));
}

#[track_caller]
pub fn remove(path: impl AsRef<Path>) {
    let path = path.as_ref();
    fs::remove_file(path)
        .or_else(|_| fs::remove_dir(path))
        .unwrap_or_else(|e| panic!("remove {}: {e}", path.display()));
}

pub fn size(path: impl AsRef<Path>) -> u64 {
    let path = path.as_ref();
    match fs::symlink_metadata(path) {
        Ok(meta) => meta.len(),
        Err(err) if err.kind() == ErrorKind::NotFound => 0,
        Err(err) => panic!("stat {}: {err}", path.display()),
    }
}

pub fn exists(path: impl AsRef<Path>) -> bool {
    fs::symlink_metadata(path).is_ok()
}
