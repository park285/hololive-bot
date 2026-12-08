use std::fs;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use hololive_scripttest::{
    Cmd, Harness, Output, executable, fails, skip, succeeds, symlink, write,
};

use super::sync_fixture::{AclEntry, chmod, set_posix_acl};

const FAKE_STAT: &str = r#"format=""
path=""
while (($# > 0)); do
  case "$1" in
    -c) format="$2"; shift 2 ;;
    *) path="$1"; shift ;;
  esac
done
case "$format" in
  %u) case "$path" in */unsafe-parent) echo 1000 ;; *) echo 0 ;; esac ;;
  %g) echo 0 ;;
  %a) case "$path" in */root-group-writable) echo 0775 ;; *) echo 0755 ;; esac ;;
  *) echo "unsupported stat format: $format" >&2; exit 2 ;;
esac
"#;

const VERIFY_EXEC: &str =
    r#"exec "$SCRIPTTEST_ROOT/scripts/deploy/verify-exec-tree-ownership.sh" "$1""#;

const USER_WRITE_ACL: &[AclEntry] = &[
    (0x01, 7, 0xFFFF_FFFF),
    (0x02, 7, 65534),
    (0x04, 5, 0xFFFF_FFFF),
    (0x10, 7, 0xFFFF_FFFF),
    (0x20, 5, 0xFFFF_FFFF),
];

fn verify_exec(h: &Harness, bin: Option<&Path>, path: &Path) -> Output {
    let cmd = Cmd::new(VERIFY_EXEC).arg(path);
    h.bash(&match bin {
        Some(bin) => cmd.bin(bin),
        None => cmd,
    })
}

fn exec_file(dir: &Path) -> PathBuf {
    let path = dir.join("compose.sh");
    write(&path, "#!/bin/sh\n");
    path
}

fn root_owned_reference() -> Option<PathBuf> {
    ["/usr/bin/env", "/bin/true", "/usr/bin/true", "/bin/sh"]
        .into_iter()
        .filter_map(|candidate| fs::canonicalize(candidate).ok())
        .find(|path| {
            fs::metadata(path)
                .is_ok_and(|info| info.uid() == 0 && info.permissions().mode() & 0o022 == 0)
        })
}

#[test]
fn exec_tree_rejects_unsafe_files() {
    let h = Harness::new();
    let dir = h.temp_dir();
    fails(
        "non-root-owned file",
        &verify_exec(&h, None, &exec_file(&dir)),
    );

    let writable = dir.join("world-writable");
    write(&writable, "x");
    chmod(&writable, 0o666);
    fails("writable file", &verify_exec(&h, None, &writable));

    let link = dir.join("root-safe-link");
    symlink("/bin/sh", &link);
    fails("symlinked exec path", &verify_exec(&h, None, &link));
}

#[test]
fn exec_tree_accepts_a_root_owned_file() {
    let Some(reference) = root_owned_reference() else {
        skip("no root-owned non-writable reference file");
        return;
    };
    let h = Harness::new();
    succeeds("root-owned file", &verify_exec(&h, None, &reference));
}

#[test]
fn exec_tree_checks_every_parent_directory() {
    let h = Harness::new();
    let dir = h.temp_dir();
    let bin = dir.join("bin");
    executable(bin.join("stat"), FAKE_STAT);

    fails(
        "non-root parent",
        &verify_exec(&h, Some(&bin), &exec_file(&dir.join("unsafe-parent"))),
    );
    succeeds(
        "root-owned chain",
        &verify_exec(&h, Some(&bin), &exec_file(&dir.join("root-owned/current"))),
    );
    fails(
        "group-writable parent",
        &verify_exec(&h, Some(&bin), &exec_file(&dir.join("root-group-writable"))),
    );
}

#[test]
fn exec_tree_rejects_a_parent_with_a_user_write_acl() {
    let h = Harness::new();
    let dir = h.temp_dir();
    let bin = dir.join("bin");
    executable(bin.join("stat"), FAKE_STAT);

    let parent = dir.join("root-owned-acl");
    let file = exec_file(&parent);
    let acl = set_posix_acl(&h, &parent, USER_WRITE_ACL);
    if !acl.ok() {
        skip(&format!("filesystem does not support POSIX ACLs: {acl}"));
        return;
    }
    fails("user write ACL", &verify_exec(&h, Some(&bin), &file));
}
