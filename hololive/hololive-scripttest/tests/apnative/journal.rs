use std::fs::{File, FileTimes};
use std::time::{Duration, SystemTime};

use hololive_scripttest::{Cmd, Harness, write};

const WINDOW_START_UNIX: u64 = 1_796_409_000;

const JOURNAL_FILES: [(&str, i64); 7] = [
    ("system.journal", -24 * 3600),
    ("user-1001.journal", -24 * 3600),
    (
        "system@a-0000000000000001-0000000000000001.journal",
        -6 * 60,
    ),
    (
        "system@b-0000000000000002-0000000000000002.journal",
        -4 * 60,
    ),
    ("system@c-0000000000000003-0000000000000003.journal~", 60),
    (
        "user-1001@d-0000000000000004-0000000000000004.journal",
        -3600,
    ),
    ("notes.txt", 60),
];

fn window_offset(seconds: i64) -> SystemTime {
    let unix = WINDOW_START_UNIX
        .checked_add_signed(seconds)
        .expect("offset stays after the epoch");
    SystemTime::UNIX_EPOCH + Duration::from_secs(unix)
}

#[test]
fn native_journal_reads_only_files_that_can_hold_the_window() {
    let h = Harness::new();
    let dir = h.temp_dir();
    for (name, offset) in JOURNAL_FILES {
        let path = dir.join(name);
        write(&path, "");
        let modified = window_offset(offset);
        File::options()
            .write(true)
            .open(&path)
            .and_then(|file| {
                file.set_times(
                    FileTimes::new()
                        .set_accessed(modified)
                        .set_modified(modified),
                )
            })
            .unwrap_or_else(|e| panic!("set mtime of {name}: {e}"));
    }

    let r = h.bash(
        &Cmd::new(
            r#"slot_issuer_unit=hololive-youtube-po.service
. "$SCRIPTTEST_ROOT/scripts/deploy/lib/ap-host-native-po.sh"
native_journal_files "$1" "$2"
"#,
        )
        .arg("2026-12-04 18:30:00 UTC")
        .arg(&dir),
    );
    assert_eq!(r.exit_code, 0, "{r}");

    let mut got: Vec<&str> = r.stdout.split_whitespace().collect();
    got.sort_unstable();
    let want: Vec<String> = [
        "system.journal",
        "system@b-0000000000000002-0000000000000002.journal",
        "system@c-0000000000000003-0000000000000003.journal~",
        "user-1001.journal",
    ]
    .iter()
    .map(|name| format!("--file={}", dir.join(name).display()))
    .collect();
    assert_eq!(got, want, "selected journal files");
}
