use std::fs::{self, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use hololive_scripttest::{Cmd, Harness, exists, fails, read, succeeds};

use super::sync_fixture::{
    SyncEnv, UNITS_DO_NOT_GENERATE, append_file, backups, chmod, commit, head, put, set_posix_acl,
};

pub const RUNTIME_PATHS: &[&str] = &[
    "data",
    "logs",
    "backups",
    "runtime-config",
    "artifacts/worker-profile",
];

const RUNTIME_SNAPSHOT: &str = r#"cd "$1/opt/current" && find data logs backups runtime-config artifacts/worker-profile \
  -printf '%p %m %U:%G\n' -type f -exec sha256sum {} + | LC_ALL=C sort"#;

const COLLECTOR_DEPLOY: &str = r#"set -euo pipefail
mount --bind "$1/run-lock" /run/lock
{ . "$2/scripts/deploy/lib/collector-slots.sh"; collector_slot_preamble c; cat "$2/scripts/deploy/lib/po-central-remote.sh"; } |
  bash -s -- c deploy \
  /opt/hololive-bot/compose/po-staging-20261118T000000Z \
  /opt/hololive-bot/compose/backups/card-po-c-20261118T000000Z \
  0123456789abcdef0123456789abcdef01234567 1.0.0 -
"#;

const COLLECTOR_IN_NAMESPACE: &str =
    r#"podman unshare unshare --mount bash -c "$COLLECTOR_DEPLOY" _ "$1" "$SCRIPTTEST_ROOT""#;

const UNSAFE_COMPOSE_LINES: &[&str] = &[
    "SPACE= value",
    "SPACE=value ",
    "COMMAND=$(id)",
    "COMMAND=`id`",
    "CONTROL=a\x01b",
];

#[test]
fn sync_opt_rejects_units_that_do_not_generate() {
    let h = Harness::new();
    let e = SyncEnv::new(&h);
    let base = e.repo("repo");

    let broken = e.clone_tree(&base, "repo-broken-unit");
    put(
        broken.join("deploy/quadlet/hololive-bot/broken.container"),
        "[Container]\nContainerName=broken\n",
    );
    commit(&h, &broken, "broken-unit");
    e.rejects(
        &e.host("host-broken-unit", "1").with(&broken, &[]),
        "broken staged unit",
        UNITS_DO_NOT_GENERATE,
    );

    let drop_in = e.clone_tree(&base, "repo-broken-dropin");
    append_file(
        drop_in.join("deploy/quadlet/optional/x-spaces/hololive-api.container.d/40-x-spaces.conf"),
        "[Container]\nUnknownKeyForSyncTest=1\n",
    );
    commit(&h, &drop_in, "broken-dropin");
    e.rejects(
        &e.host("host-broken-dropin", "1").with(&drop_in, &[]),
        "broken x-spaces drop-in",
        UNITS_DO_NOT_GENERATE,
    );

    let host = e.host("host-dropin-disabled", "0");
    e.syncs(&host.with(&drop_in, &[]), "disabled x-spaces drop-in");
    for unit in ["hololive-api", "hololive-alarm-worker"] {
        assert!(
            !exists(host.installed(&format!("{unit}.container.d/40-x-spaces.conf"))),
            "x-spaces drop-in stayed installed for {unit} with HOLOLIVE_X_SPACES_ENABLED=0"
        );
    }
}

#[test]
fn sync_opt_rejects_an_exhausted_connection_budget() {
    let h = Harness::new();
    let e = SyncEnv::new(&h);
    let repo = e.repo("repo");
    let host = e.host("host", "0");
    append_file(host.compose(), "BOT_POSTGRES_POOL_MAX_CONNS=40\n");
    e.rejects(
        &host.with(&repo, &[]),
        "connection budget",
        "PostgreSQL connection budget check failed",
    );
}

#[test]
fn sync_opt_rejects_unsafe_compose_values() {
    let h = Harness::new();
    let e = SyncEnv::new(&h);
    let repo = e.repo("repo");
    for (i, line) in UNSAFE_COMPOSE_LINES.iter().enumerate() {
        let host = e.host(&format!("host-invalid-env-{i}"), "1");
        append_file(host.compose(), &format!("{line}\n"));
        e.rejects(
            &host.with(&repo, &[]),
            &format!("invalid compose env {line}"),
            "[ERROR]",
        );
    }
}

fn runtime_snapshot(h: &Harness, host: &Path) -> String {
    let r = h.bash(&Cmd::new(RUNTIME_SNAPSHOT).arg(host));
    succeeds("runtime snapshot", &r);
    r.stdout
}

fn writable_execution_path(root: &Path) -> Option<String> {
    let mut pending = vec![PathBuf::new()];
    while let Some(rel) = pending.pop() {
        let path = root.join(&rel);
        let info = fs::symlink_metadata(&path)
            .unwrap_or_else(|e| panic!("stat execution path {}: {e}", path.display()));
        let rel_name = if rel.as_os_str().is_empty() {
            ".".to_owned()
        } else {
            rel.display().to_string()
        };
        if info.is_dir() && RUNTIME_PATHS.contains(&rel_name.as_str()) {
            continue;
        }
        if info.permissions().mode() & 0o022 != 0 {
            return Some(rel_name);
        }
        if info.is_dir() {
            pending.extend(
                sorted_children(&path)
                    .into_iter()
                    .rev()
                    .map(|name| rel.join(name)),
            );
        }
    }
    None
}

fn sorted_children(dir: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("walk execution tree {}: {e}", dir.display()))
        .map(|entry| entry.expect("execution tree entry").file_name())
        .collect();
    names.sort();
    names
}

pub fn unreviewed_runtime_repo(e: &SyncEnv<'_>, name: &str) -> PathBuf {
    let repo = e.repo(name);
    put(repo.join("runtime-config/unreviewed"), "unreviewed\n");
    repo
}

#[test]
fn sync_opt_preserve_runtime_keeps_runtime_bytes() {
    let h = Harness::new();
    let e = SyncEnv::new(&h);
    let repo = unreviewed_runtime_repo(&e, "repo");
    let host = e.host("host", "0");
    for path in RUNTIME_PATHS {
        let retained = host.at(&format!("opt/current/{path}/retained"));
        put(&retained, "runtime-owned\n");
        chmod(&retained, 0o660);
    }

    let before = runtime_snapshot(&h, &host.0);
    e.syncs(
        &host.with(&repo, &["--preserve-runtime"]),
        "runtime-preserving sync",
    );
    assert!(
        runtime_snapshot(&h, &host.0) == before,
        "artifact-only sync changed runtime bytes, ownership or mode"
    );
    assert_eq!(
        read(host.at("opt/current/.source-revision")).trim(),
        head(&h, &repo),
        "artifact-only sync did not publish the staged tree"
    );
    let writable = writable_execution_path(&host.at("opt/current"));
    assert!(
        writable.is_none(),
        "artifact-only sync installed group- or other-writable execution files: {writable:?}"
    );
    for backup in backups(&host, "") {
        assert!(
            !exists(backup.join("runtime-config")),
            "artifact-only backup copied runtime configuration"
        );
    }
}

#[test]
fn sync_opt_retains_every_earlier_recovery_point() {
    let h = Harness::new();
    let e = SyncEnv::new(&h);
    let repo = e.repo("repo");
    let host = e.host("host", "0");
    for n in ["1", "2", "3", "4"] {
        put(
            host.at(&format!("opt/current.bak-old-{n}/marker")),
            format!("retained-{n}\n"),
        );
    }

    e.syncs(&host.with(&repo, &[]), "first retained-backup sync");
    let initial = backups(&host, "")
        .into_iter()
        .rfind(|backup| {
            fs::read_to_string(backup.join("marker")).is_ok_and(|data| data == "old current\n")
        })
        .expect("first sync did not retain the original execution tree");

    e.syncs(&host.with(&repo, &[]), "repeated retained-backup sync");
    assert_eq!(
        read(initial.join("marker")),
        "old current\n",
        "same-revision sync replaced the original recovery point"
    );
    for n in ["1", "2", "3", "4"] {
        assert_eq!(
            read(host.at(&format!("opt/current.bak-old-{n}/marker"))),
            format!("retained-{n}\n"),
            "repeated sync changed backup old-{n}"
        );
    }

    let source = backups(&host, "")
        .into_iter()
        .rfind(|backup| exists(backup.join(".source-revision")));
    assert!(
        source.is_some_and(|source| {
            read(source.join(".source-revision")).trim() == head(&h, &repo)
        }),
        "repeated sync did not retain the previously deployed source"
    );
}

#[test]
fn sync_opt_and_collector_c_reject_a_held_central_writer_lock() {
    let h = Harness::new();
    let e = SyncEnv::new(&h);
    let repo = e.repo("repo");
    let host = e.host("host", "0");

    let held_lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o644)
        .open(host.at("run-lock/hololive-quadlet-redeploy.lock"))
        .expect("open writer lock");
    held_lock.lock().expect("flock writer lock");

    let central_writer = "another central Quadlet writer is running";
    e.rejects(
        &host.with(&repo, &[]),
        "central writer lock",
        central_writer,
    );
    e.rejects(
        &host.with(&repo, &["--source-only", &head(&h, &repo)]),
        "source-only writer lock",
        central_writer,
    );

    let r = h.bash(
        &Cmd::new(COLLECTOR_IN_NAMESPACE)
            .arg(&host.0)
            .env("COLLECTOR_DEPLOY", COLLECTOR_DEPLOY),
    );
    fails("collector c with a held central writer lock", &r);
    assert!(
        r.combined().contains("another Quadlet writer is running"),
        "collector c did not reject the central writer lock:\n{r}"
    );
    drop(held_lock);
}

pub fn user_write_acl(h: &Harness, path: &Path) {
    let uid = rustix::process::getuid().as_raw();
    let out = set_posix_acl(
        h,
        path,
        &[
            (0x01, 7, 0xFFFF_FFFF),
            (0x02, 6, uid),
            (0x04, 5, 0xFFFF_FFFF),
            (0x10, 5, 0xFFFF_FFFF),
            (0x20, 5, 0xFFFF_FFFF),
        ],
    );
    assert!(out.ok(), "set POSIX ACL on {}: {out}", path.display());
}
