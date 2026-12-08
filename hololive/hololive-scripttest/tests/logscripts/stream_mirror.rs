use std::path::Path;

use hololive_scripttest::{Cmd, Harness, executable, exists, read, remove, size, succeeds, write};

const STREAM_MIRROR_APPEND: &str =
    r#"source "$SCRIPTTEST_ROOT/scripts/logs/lib/stream.sh"; stream_mirror_append_file "$1" "$2""#;

const FAKE_STREAM_LOGS: &str = r#"set -euo pipefail
[[ "${1:-}" == tail ]] || exit 2
dd if=/dev/zero bs=256 count=8 status=none | tr '\0' 'x'
sleep 5
"#;

const STREAM_WORKER_PROBE: &str = r#"source "$SCRIPTTEST_ROOT/scripts/logs/lib/stream.sh"
(run_stream_service_worker hololive-api) >/dev/null 2>&1 &
worker=$!
sleep 1
find "$REPO_ROOT/logs/mirror" -type f -size +64c -print
pkill -TERM -P "$worker" 2>/dev/null || true
kill "$worker" 2>/dev/null || true
wait "$worker" 2>/dev/null || true"#;

fn append_chunk(h: &Harness, log: &Path, chunk: &Path, label: &str) {
    write(chunk, format!("{label}\n"));
    succeeds(
        &format!("append {label}"),
        &h.bash(
            &Cmd::new(STREAM_MIRROR_APPEND)
                .arg(log)
                .arg(chunk)
                .env("STREAM_MIRROR_MAX_BYTES", "20")
                .env("STREAM_MIRROR_MAX_ROTATIONS", "2"),
        ),
    );
}

#[track_caller]
fn expect_rotation(log: &Path, step: &str, want: &[(&str, &str)]) {
    for (suffix, content) in want {
        let got = read(format!("{}{suffix}", log.display()));
        assert_eq!(got, format!("{content}\n"), "after {step}, bot.log{suffix}");
    }
}

#[test]
fn stream_mirror_rotates_and_prunes() {
    let h = Harness::new();
    let dir = h.temp_dir();
    let log = dir.join("mirror").join("bot.log");
    let chunk = dir.join("chunk");

    write(&log, "");
    remove(&log);
    append_chunk(&h, &log, &chunk, "first-entry");
    expect_rotation(&log, "first chunk", &[("", "first-entry")]);
    append_chunk(&h, &log, &chunk, "second-entry");
    expect_rotation(
        &log,
        "second chunk",
        &[("", "second-entry"), (".1", "first-entry")],
    );
    append_chunk(&h, &log, &chunk, "third-entry");
    expect_rotation(
        &log,
        "third chunk",
        &[
            ("", "third-entry"),
            (".1", "second-entry"),
            (".2", "first-entry"),
        ],
    );
    append_chunk(&h, &log, &chunk, "fourth-entry");
    expect_rotation(&log, "fourth chunk", &[(".2", "second-entry")]);

    assert!(
        !exists(format!("{}.3", log.display())),
        "rotation kept bot.log.3 beyond the retention limit"
    );
}

#[test]
fn stream_worker_bounds_live_mirror() {
    let h = Harness::new();
    let dir = h.temp_dir();
    let repo = dir.join("worker-repo");
    let fake_logs = dir.join("fake-logs.sh");
    write(repo.join("logs").join("mirror").join(".keep"), "");
    executable(&fake_logs, FAKE_STREAM_LOGS);

    let r = h.bash(
        &Cmd::new(STREAM_WORKER_PROBE)
            .env("REPO_ROOT", &repo)
            .env("SCRIPT_PATH", &fake_logs)
            .env("STREAM_MIRROR_MAX_BYTES", "64")
            .env("STREAM_MIRROR_MAX_ROTATIONS", "1"),
    );
    succeeds("stream worker", &r);
    let oversized = r.stdout.trim();
    assert!(
        oversized.is_empty(),
        "stream worker left oversized mirror files: {oversized}"
    );

    let mirror = repo.join("logs").join("mirror").join("hololive-api.log");
    assert!(
        size(&mirror) != 0 || size(format!("{}.1", mirror.display())) != 0,
        "stream worker did not append live output"
    );
}
