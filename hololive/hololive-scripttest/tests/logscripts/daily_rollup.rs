use std::fs;
use std::path::{Path, PathBuf};

use hololive_scripttest::{
    Cmd, Harness, Output, exists, fails, perm, read, succeeds, symlink, write,
};

const DAILY_ROLLUP_SOURCE: &str = r#". "$SCRIPTTEST_ROOT/scripts/logs/daily-rollup-logs.sh"
"#;

const SNAPSHOT_INTO_FRESH_STAGE: &str = r#"snapshot_and_truncate_log "$1" "$(mktemp -d "$LOG_ROLLUP_STATE_DIR/.rollup.XXXXXX")/svc.log""#;

struct RollupFixture {
    tmp: PathBuf,
    logs: PathBuf,
    state: PathBuf,
}

impl RollupFixture {
    fn new(h: &Harness) -> Self {
        let tmp = h.temp_dir();
        let f = Self {
            logs: tmp.join("logs"),
            state: tmp.join("state"),
            tmp,
        };
        write(f.logs.join(".keep"), "");
        write(f.state.join(".keep"), "");
        f
    }

    fn source(&self, h: &Harness, body: &str, args: &[&Path]) -> Output {
        h.bash(
            &Cmd::new(format!("{DAILY_ROLLUP_SOURCE}{body}"))
                .args(args)
                .env("LOG_ROOT", &self.logs)
                .env("LOG_ROLLUP_STATE_DIR", &self.state),
        )
    }

    fn once(&self, h: &Harness, env: &[&str]) -> Output {
        h.bash(
            &Cmd::new(r#"exec "$SCRIPTTEST_ROOT/scripts/logs/daily-rollup-logs.sh" once"#)
                .env("LOG_ROOT", &self.logs)
                .env("LOG_ROLLUP_STATE_DIR", &self.state)
                .envs(env.iter().copied()),
        )
    }
}

#[track_caller]
fn require_content(path: &Path, want: &str) {
    assert_eq!(read(path), want, "{}", path.display());
}

#[track_caller]
fn require_regular(path: &Path) {
    let kind = fs::symlink_metadata(path)
        .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()))
        .file_type();
    assert!(
        kind.is_file(),
        "{} is {kind:?}, want a regular file",
        path.display()
    );
}

fn entries_with_prefix(dir: &Path, prefix: &str) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|entry| {
            entry
                .expect("read dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.starts_with(prefix))
        .collect()
}

fn archive_member(h: &Harness, archive: &Path, name: &str) -> String {
    let out = h.bash(&Cmd::new(r#"tar -xzOf "$1" "$2""#).arg(archive).arg(name));
    succeeds(&format!("read {name} from {}", archive.display()), &out);
    out.stdout
}

fn is_last_success_metric(line: &str) -> bool {
    line.strip_prefix("hololive_log_rollup_last_success_timestamp_seconds ")
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

#[test]
fn snapshot_refuses_symlinked_log() {
    let h = Harness::new();
    let f = RollupFixture::new(&h);
    let secret = f.tmp.join("secret");
    write(&secret, "SECRET");
    let log_path = f.logs.join("svc.log");
    symlink(&secret, &log_path);

    let r = f.source(&h, SNAPSHOT_INTO_FRESH_STAGE, &[&log_path]);
    fails("snapshot of a symlinked log", &r);
    require_content(&secret, "SECRET");
    assert_eq!(perm(&secret), 0o600, "symlink target mode changed");
    assert!(
        fs::symlink_metadata(&log_path)
            .expect("stat planted log")
            .file_type()
            .is_symlink(),
        "planted symlink was replaced"
    );
}

#[test]
fn snapshot_keeps_open_writers_on_visible_log() {
    let h = Harness::new();
    let f = RollupFixture::new(&h);
    let log_path = f.logs.join("ok.log");
    let snapshot = f.state.join("snapshot").join("ok.log");
    write(&log_path, "before-rollup\n");
    write(f.state.join("snapshot").join(".keep"), "");

    succeeds(
        "snapshot with an open writer",
        &f.source(
            &h,
            r#"exec {held}>>"$1"
printf 'held-before\n' >&"$held"
snapshot_and_truncate_log "$1" "$2"
printf 'held-after\n' >&"$held""#,
            &[&log_path, &snapshot],
        ),
    );
    assert!(
        read(&snapshot).contains("held-before"),
        "snapshot lost the write made before truncation"
    );
    assert!(
        read(&log_path).contains("held-after"),
        "open writer did not keep writing to the visible log"
    );
}

#[test]
fn snapshot_refuses_multi_link_inode() {
    let h = Harness::new();
    let f = RollupFixture::new(&h);
    let log_path = f.logs.join("hardlink.log");
    let alias = f.tmp.join("hardlink-alias.log");
    write(&log_path, "hardlink-content\n");
    fs::hard_link(&log_path, &alias).expect("link");

    let r = f.source(
        &h,
        r#"snapshot_and_truncate_log "$1" "$(mktemp -d "$LOG_ROLLUP_STATE_DIR/.rollup.XXXXXX")/hardlink.log""#,
        &[&log_path],
    );
    assert_eq!(r.exit_code, 77, "multi-link snapshot exit: {r}");
    require_content(&log_path, "hardlink-content\n");
    require_content(&alias, "hardlink-content\n");
}

#[test]
fn rollup_ignores_planted_legacy_log_root_lock_symlink() {
    let h = Harness::new();
    let f = RollupFixture::new(&h);
    let target = f.tmp.join("lock-secret");
    write(&target, "LOCKSECRET");
    symlink(&target, f.logs.join(".daily-rollup.lock"));
    succeeds(
        "rollup with a legacy lock symlink",
        &f.source(&h, "rollup_once", &[]),
    );
    require_content(&target, "LOCKSECRET");
}

#[test]
fn rollup_ignores_planted_state_lock_dir_symlink() {
    let h = Harness::new();
    let f = RollupFixture::new(&h);
    let target = f.tmp.join("lock-dir-target");
    let planted = f.tmp.join("planted-lock-dir");
    write(target.join(".keep"), "");
    symlink(&target, &planted);
    fails(
        "rollup with a symlinked lock dir",
        &f.source(&h, r#"LOCK_DIR="$1"; rollup_once"#, &[&planted]),
    );
    assert!(
        fs::symlink_metadata(&target)
            .expect("stat lock target")
            .is_dir(),
        "state lock target was modified"
    );
}

#[test]
fn rollup_ignores_planted_pre_existing_archive_symlink() {
    let h = Harness::new();
    let f = RollupFixture::new(&h);
    let secret = f.tmp.join("archive-secret");
    write(&secret, "ARCHIVESECRET");
    write(f.logs.join("evil.log"), "archive me\n");
    write(f.logs.join("archive").join(".keep"), "");
    symlink(
        &secret,
        f.logs.join("archive").join("evil-2026-06-20.log.tar.gz"),
    );
    succeeds(
        "rollup over an archive symlink",
        &f.source(&h, "ROLLUP_DATE=2026-06-20; rollup_once", &[]),
    );
    require_content(&secret, "ARCHIVESECRET");
}

#[test]
fn rollup_stages_outside_log_root() {
    let h = Harness::new();
    let f = RollupFixture::new(&h);
    write(f.logs.join("safe.log"), "safe log\n");
    succeeds(
        "safe rollup",
        &f.source(&h, "ROLLUP_DATE=2026-06-20; rollup_once", &[]),
    );
    let staged = entries_with_prefix(&f.logs, ".daily-rollup-");
    assert!(
        staged.is_empty(),
        "rollup staging leaked into LOG_ROOT: {staged:?}"
    );
    require_regular(&f.logs.join("archive").join("safe-2026-06-20.log.tar.gz"));
}

#[test]
fn once_mode_archives_truncates_and_skips_mirrors() {
    let h = Harness::new();
    let f = RollupFixture::new(&h);
    let mirror = f.logs.join("remote").join("osaka").join("collector-a.log");
    write(f.logs.join("bot.log"), "bot yesterday\n");
    write(&mirror, "collector mirror\n");
    symlink(
        "remote/osaka/collector-a.log",
        f.logs.join("collector-a.log"),
    );
    let archive = f.logs.join("archive").join("bot-2026-05-20.log.tar.gz");

    for run in ["first run", "idempotent rerun"] {
        succeeds(run, &f.once(&h, &["LOG_ROLLUP_DATE=2026-05-20"]));
        require_regular(&archive);
    }
    require_content(&f.logs.join("bot.log"), "");
    require_content(&mirror, "collector mirror\n");
    assert_eq!(
        archive_member(&h, &archive, "bot.log"),
        "bot yesterday\n",
        "archived bot.log, want the pre-rollup content"
    );
}

#[test]
fn once_mode_restricts_to_selected_files() {
    let h = Harness::new();
    let f = RollupFixture::new(&h);
    write(f.logs.join("producer.log"), "producer regular\n");
    write(f.logs.join("legacy.log"), "legacy regular\n");
    succeeds(
        "filtered rollup",
        &f.once(
            &h,
            &[
                "LOG_ROLLUP_DATE=2026-05-21",
                "LOG_ROLLUP_FILES=producer.log",
            ],
        ),
    );
    require_regular(
        &f.logs
            .join("archive")
            .join("producer-2026-05-21.log.tar.gz"),
    );
    require_content(&f.logs.join("legacy.log"), "legacy regular\n");
}

#[test]
fn once_mode_emits_atomic_world_readable_last_success_metric() {
    let h = Harness::new();
    let f = RollupFixture::new(&h);
    let metrics = f.tmp.join("textfile");
    write(f.logs.join("svc.log"), "metric log\n");
    write(metrics.join(".keep"), "");
    let metrics_env = format!("LOG_ROLLUP_METRICS_DIR={}", metrics.display());
    succeeds(
        "metric rollup",
        &f.once(&h, &["LOG_ROLLUP_DATE=2026-05-22", &metrics_env]),
    );

    let prom = metrics.join("hololive_log_rollup.prom");
    let got = read(&prom);
    assert!(
        got.split('\n').any(is_last_success_metric),
        "metric file = {got:?}, want a last-success timestamp"
    );
    assert_eq!(perm(&prom), 0o644, "metric file mode");
    let staged = entries_with_prefix(&metrics, ".hololive_log_rollup.");
    assert!(staged.is_empty(), "metric staging leaked: {staged:?}");
}

#[test]
fn once_mode_absent_metrics_dir_is_a_no_op() {
    let h = Harness::new();
    let f = RollupFixture::new(&h);
    let absent = f.tmp.join("absent");
    write(f.logs.join("svc.log"), "noop log\n");
    let metrics_env = format!("LOG_ROLLUP_METRICS_DIR={}", absent.display());
    succeeds(
        "rollup with absent metrics dir",
        &f.once(&h, &["LOG_ROLLUP_DATE=2026-05-23", &metrics_env]),
    );
    assert!(!exists(&absent), "absent metrics dir was created");
}
