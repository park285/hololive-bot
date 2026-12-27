use std::path::PathBuf;

use hololive_scripttest::{Cmd, Harness, path, succeeds, symlink};

const LOGS: &str = r#""$1/scripts/logs/logs.sh" "${@:2}""#;

const PRUNE: &str = r#"mkdir -p "$1"/logs/{backfill,archive}
touch -d '40 days ago' "$1/logs/backfill/hololive-api.log" "$1/logs/archive/hololive-api.log.gz"
touch "$1/logs/backfill/collector-c.log" "$1/logs/archive/collector-c.log.gz"
"$1/scripts/logs/logs.sh" prune >&2
find "$1/logs" -type f -printf '%P\n' | sort"#;

fn repo(h: &Harness) -> PathBuf {
    let repo = h.temp_dir();
    symlink(path("scripts"), repo.join("scripts"));
    repo
}

#[test]
fn unknown_command_fails() {
    let h = Harness::new();
    let out = h.bash(&Cmd::new(LOGS).arg(repo(&h)).arg("no-such-command"));
    assert_eq!(out.exit_code, 1, "{out}");
    assert!(
        out.stderr
            .contains("ERROR: unknown command: no-such-command\n"),
        "{out}"
    );
}

#[test]
fn prune_removes_only_expired_backfill_and_archive_files() {
    let h = Harness::new();
    let out = h.bash(&Cmd::new(PRUNE).arg(repo(&h)));
    succeeds("prune", &out);
    assert_eq!(
        out.stdout, "archive/collector-c.log.gz\nbackfill/collector-c.log\n",
        "{out}"
    );
}
