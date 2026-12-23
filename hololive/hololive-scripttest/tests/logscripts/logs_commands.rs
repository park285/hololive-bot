use std::path::PathBuf;

use hololive_scripttest::{Cmd, Harness, path, succeeds, symlink};

const LOGS: &str = r#""$1/scripts/logs/logs.sh" "${@:2}""#;

const PRUNE: &str = r#"mkdir -p "$1"/logs/{mirror,canary,runtime/pids}
touch -d '40 days ago' "$1/logs/mirror/hololive-api.log.1" "$1/logs/canary/outbox-per-room-canary.log"
touch "$1/logs/mirror/collector-c.log.1"
printf '%s\n' "$$" >"$1/logs/runtime/pids/hololive-api.pid"
: >"$1/logs/runtime/pids/collector.pid"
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
fn prune_cleans_files_left_by_retired_commands() {
    let h = Harness::new();
    let out = h.bash(&Cmd::new(PRUNE).arg(repo(&h)));
    succeeds("prune", &out);
    assert_eq!(
        out.stdout, "mirror/collector-c.log.1\nruntime/pids/hololive-api.pid\n",
        "{out}"
    );
}
