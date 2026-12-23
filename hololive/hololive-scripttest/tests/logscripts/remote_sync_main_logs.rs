use hololive_scripttest::{Cmd, Harness, succeeds};

const REMOTE_SYNC: &str = r#"unset HOL_LOG_CENTRAL_LOG_DIR HOL_LOG_CENTRAL_SERVICES HOL_LOG_OSAKA_LOG_DIR HOL_LOG_OSAKA_SERVICES
source "$SCRIPTTEST_ROOT/scripts/logs/remote-sync-main-logs.sh" >/dev/null
"#;

fn remote_sync_lines(h: &Harness, body: &str) -> Vec<String> {
    let r = h.bash(&Cmd::new(format!("{REMOTE_SYNC}{body}")));
    succeeds(body, &r);
    r.stdout
        .trim_end_matches('\n')
        .split('\n')
        .map(str::to_owned)
        .collect()
}

#[test]
fn remote_sync_defaults() {
    let h = Harness::new();
    for (body, want) in [
        (
            r#"printf '%s\n' "$CENTRAL_REMOTE_LOG_DIR""#,
            "/var/log/hololive-bot",
        ),
        (
            r#"printf '%s\n' "$CENTRAL_SERVICES""#,
            "hololive-api alarm-worker collector-c",
        ),
        (
            r#"printf '%s\n' "$OSAKA_REMOTE_LOG_DIR""#,
            "/var/log/hololive-bot",
        ),
        (r#"printf '%s\n' "$OSAKA_SERVICES""#, "collector-a"),
    ] {
        assert_eq!(remote_sync_lines(&h, body).join("\n"), want, "{body}");
    }
}

#[test]
fn remote_sync_includes_rotated_and_archived_logs() {
    let h = Harness::new();
    for (args, want) in [
        ("hololive-api", &["hololive-api.log.*"][..]),
        ("collector-c", &["archive/collector-c*"][..]),
        (
            "collector-a",
            &["collector-a.log.*", "archive/collector-a*"][..],
        ),
    ] {
        let got = remote_sync_lines(&h, &format!("remote_log_include_patterns {args}"));
        for pattern in want {
            assert!(
                got.iter().any(|line| line == pattern),
                "remote_log_include_patterns {args} = {got:?}, missing {pattern:?}"
            );
        }
    }
}

#[test]
fn remote_sync_status_reports_each_mirror_log() {
    let h = Harness::new();
    let got = remote_sync_lines(&h, "status_remote central");
    for service in ["hololive-api", "alarm-worker", "collector-c"] {
        assert!(
            got.iter().any(|line| {
                line.starts_with(&format!("{service}: mirror="))
                    && line.contains(&format!("/central/{service}.log"))
            }),
            "status_remote central = {got:?}, missing the {service} mirror line"
        );
    }
}
