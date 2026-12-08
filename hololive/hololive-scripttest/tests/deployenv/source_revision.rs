use std::path::PathBuf;

use hololive_scripttest::{Cmd, Harness, executable, fails, succeeds, write};

const SOURCE_REVISION: &str = ". \"$SCRIPTTEST_ROOT/scripts/deploy/lib/source-revision.sh\"\n";

fn git_fixture(h: &Harness) -> (PathBuf, String) {
    let dir = h.temp_dir();
    write(dir.join("tracked"), "clean\n");
    let out = h.bash(
        &Cmd::new(
            "git init -q
git add tracked
git -c user.name=fixture -c user.email=fixture@example.invalid commit -qm initial
git rev-parse HEAD",
        )
        .dir(&dir),
    );
    succeeds("git fixture", &out);
    (dir, out.stdout.trim().to_owned())
}

fn source_revision(h: &Harness, dir: &std::path::Path) -> hololive_scripttest::Output {
    h.bash(&Cmd::new(format!(r#"{SOURCE_REVISION}deploy_source_revision "$1""#)).arg(dir))
}

#[test]
fn clean_checkout_resolves_full_head() {
    let h = Harness::new();
    let (dir, head) = git_fixture(&h);
    let out = source_revision(&h, &dir);
    succeeds("clean checkout", &out);
    assert_eq!(out.stdout.trim(), head);
}

#[test]
fn dirty_checkout_fails_closed() {
    let h = Harness::new();
    for (name, file, content) in [
        ("tracked change", "tracked", "dirty\n"),
        ("untracked change", "untracked", "untracked\n"),
    ] {
        let (dir, _) = git_fixture(&h);
        write(dir.join(file), content);
        fails(name, &source_revision(&h, &dir));
    }
}

#[test]
fn verify_object_revision() {
    const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";
    let zeros = "0".repeat(40);
    let h = Harness::new();
    for (name, label, expected, ok) in [
        ("exact image revision", REVISION, REVISION, true),
        ("unknown expected revision", "unknown", "unknown", false),
        ("missing image revision", "", REVISION, false),
        ("mismatched image revision", zeros.as_str(), REVISION, false),
    ] {
        let podman = h.temp_dir().join("podman");
        executable(&podman, "printf '%s\\n' \"${FAKE_REVISION_LABEL:-}\"\n");
        let out = h.bash(
            &Cmd::new(format!(
                r#"{SOURCE_REVISION}deploy_verify_object_revision "$1" image image:fixture "$2""#
            ))
            .arg(&podman)
            .arg(expected)
            .env("FAKE_REVISION_LABEL", label),
        );
        if ok {
            succeeds(name, &out);
        } else {
            fails(name, &out);
        }
    }
}
