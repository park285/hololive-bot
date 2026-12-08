use std::fs;
use std::io::Write as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hololive_scripttest::{Harness, Output, executable, exists, path, read, write};

use super::central::{
    COLLECTOR_MANIFEST, NEW_ID, NEW_REVISION, ROOTFS_MANIFEST, require, run_with_args,
};
use super::fixture::TRANSFER_ENTRY;

pub fn sha256_hex(content: &str) -> String {
    let mut child = Command::new("sha256sum")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start sha256sum");
    child
        .stdin
        .take()
        .expect("sha256sum stdin")
        .write_all(content.as_bytes())
        .expect("feed sha256sum");
    let out = child.wait_with_output().expect("run sha256sum");
    assert!(out.status.success(), "sha256sum failed");
    String::from_utf8_lossy(&out.stdout[..64]).into_owned()
}

pub fn digest(path: impl AsRef<Path>) -> String {
    sha256_hex(&read(path))
}

pub fn sums<S: AsRef<str>>(dir: impl AsRef<Path>, names: &[S]) -> String {
    if names.is_empty() {
        return String::new();
    }
    let out = Command::new("sha256sum")
        .arg("--")
        .args(names.iter().map(AsRef::as_ref))
        .current_dir(dir)
        .output()
        .expect("run sha256sum");
    assert!(
        out.status.success(),
        "sha256sum: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("sha256sum output is UTF-8")
}

pub fn copy_file(from: impl AsRef<Path>, to: impl AsRef<Path>) {
    write(to, read(from));
}

fn non_empty_lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n')
        .map(|line| line.strip_suffix('\n').unwrap_or(line))
        .filter(|line| !line.trim().is_empty())
        .collect()
}

fn central_payload() -> Vec<String> {
    let files = read(path("scripts/deploy/po-central-files.txt"));
    let mut payload: Vec<String> = files
        .trim_end_matches('\n')
        .split('\n')
        .map(str::to_owned)
        .collect();
    let manifest = read(path(
        "hololive/hololive-api/scripts/migrations/manifest.txt",
    ));
    for line in &non_empty_lines(&manifest)[1..] {
        let name = line
            .split_whitespace()
            .nth(1)
            .expect("manifest migration name");
        payload.push(format!("hololive/hololive-api/scripts/migrations/{name}"));
        payload.push(format!(
            "hololive/hololive-api/scripts/migrations/contracts/{name}"
        ));
    }
    payload
}

fn collect_files(dir: &Path, rel: &str, files: &mut Vec<String>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("walk {}: {e}", dir.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|e| panic!("walk {}: {e}", dir.display()));
        let name = entry.file_name().to_string_lossy().into_owned();
        let child = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        if entry.file_type().expect("entry type").is_dir() {
            collect_files(&entry.path(), &child, files);
        } else {
            files.push(child);
        }
    }
}

pub fn files_under(dir: impl AsRef<Path>) -> Vec<String> {
    let mut files = Vec::new();
    collect_files(dir.as_ref(), "", &mut files);
    files.sort();
    files
}

const COORDINATOR_EXTRAS: [&str; 5] = [
    "scripts/deploy/po-central-cutover.sh",
    "scripts/deploy/lib/source-revision.sh",
    "scripts/deploy/lib/po-central-remote.sh",
    "scripts/deploy/po-central-files.txt",
    "hololive/hololive-api/VERSION",
];

const PAIR_FILES: [&str; 10] = [
    "image.tar",
    "image.tar.sha256",
    "image-id",
    ROOTFS_MANIFEST,
    "collector-image.tar",
    "collector-image.tar.sha256",
    "collector-image-id",
    COLLECTOR_MANIFEST,
    "source-files.sha256",
    "transport-files.sha256",
];

fn seal_pair(pair: &Path, tool: &Path, payload: &[String]) {
    for (prefix, manifest) in [("", ROOTFS_MANIFEST), ("collector-", COLLECTOR_MANIFEST)] {
        let tar = format!("{prefix}image.tar");
        write(pair.join(&tar), format!("{prefix}image"));
        write(pair.join(format!("{tar}.sha256")), sums(pair, &[&tar]));
        write(
            pair.join(format!("{prefix}image-id")),
            format!("{NEW_ID}\n"),
        );
        write(
            pair.join(manifest),
            format!(r#"{{"source_revision": "{NEW_REVISION}", "architecture": "arm64"}}"#),
        );
    }
    write(pair.join("source-files.sha256"), sums(tool, payload));
    write(
        pair.join("transport-files.sha256"),
        sums(
            pair,
            &[
                "source-files.sha256",
                ROOTFS_MANIFEST,
                COLLECTOR_MANIFEST,
                "image-id",
                "collector-image-id",
                "image.tar.sha256",
                "collector-image.tar.sha256",
            ],
        ),
    );
}

fn stage_tool(tool: &Path, payload: &[String]) {
    for name in payload.iter().map(String::as_str).chain(COORDINATOR_EXTRAS) {
        copy_file(path(name), tool.join(name));
    }
}

fn staged_dirs(remote: &Path) -> Vec<PathBuf> {
    fs::read_dir(remote)
        .expect("list remote")
        .map(|entry| entry.expect("remote entry").path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("po-staging-"))
        })
        .collect()
}

fn require_staged_copy(
    r: &Output,
    staged: &Path,
    (tool, pair): (&Path, &Path),
    payload: &[String],
) {
    let mut want: Vec<String> = payload
        .iter()
        .cloned()
        .chain(PAIR_FILES.iter().map(|f| (*f).to_owned()))
        .collect();
    want.sort();
    require(
        files_under(staged) == want,
        "staging holds exactly the payload and the sealed pair",
        r,
    );
    for name in payload {
        require(
            read(staged.join(name)) == read(tool.join(name)),
            &format!("payload copied byte for byte: {name}"),
            r,
        );
    }
    for name in PAIR_FILES {
        require(
            read(staged.join(name)) == read(pair.join(name)),
            &format!("pair copied byte for byte: {name}"),
            r,
        );
    }
}

#[test]
fn verified_pair_transfer_stages_exactly_the_payload_and_sealed_pair() {
    let h = Harness::new();
    let state = h.temp_dir();
    let (tool, pair, remote, bin) = (
        state.join("tool"),
        state.join("pair"),
        state.join("remote"),
        state.join("bin"),
    );
    let payload = central_payload();
    stage_tool(&tool, &payload);
    for dir in [&pair, &remote] {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(dir)
            .unwrap_or_else(|e| panic!("mkdir: {e}"));
    }
    seal_pair(&pair, &tool, &payload);
    executable(
        bin.join("ssh"),
        "shift\ncommand=\"$*\"\nexec bash -c \"${command//\"$REMOTE_ROOT\"/\"$FAKE_REMOTE\"}\"\n",
    );
    let seal = digest(pair.join("transport-files.sha256"));
    let r = run_with_args(
        &h,
        TRANSFER_ENTRY,
        &[state.as_os_str(), "transfer".as_ref(), seal.as_ref()],
    );
    let staged = staged_dirs(&remote);
    require(
        r.exit_code == 0 && staged.len() == 1 && exists(state.join("remote-body")),
        "verified pair transfer reaches the remote quiesce with the installed rsync",
        &r,
    );
    require_staged_copy(&r, &staged[0], (&tool, &pair), &payload);
}
