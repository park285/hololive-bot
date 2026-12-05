use std::fs;
use std::path::Path;
use std::time::Duration;

use hololive_shared::xspaces::ErrorCode;
use tokio::sync::Mutex;

use super::{CollectionError, Collector, Decoded, ProcessCollector, decode};
use crate::xspaces::tests::cookies;

const HELPER_SCRIPT: &str = r#"mode=; read -r mode < mode; : > mode
case "$mode" in
garbage) read -r line; echo 'not json'; while read -r line; do :; done ;;
exit) read -r line; exit 3 ;;
hang) while read -r line; do :; done ;;
esac
while IFS= read -r line; do
  printf '{"spaces":[{"space_id":"%s","creator_id":"1","title":"t","started_at":"2026-01-01T00:00:00Z"}]}\n' "$$"
done"#;

fn reported(raw: &str) -> CollectionError {
    match decode(raw.as_bytes()) {
        Decoded::Reported(failure) => failure,
        Decoded::Spaces(_) => panic!("expected a reported failure for {raw}"),
        Decoded::Malformed => CollectionError::helper_output(String::new()),
    }
}

#[test]
fn reported_failures_keep_validated_diagnostics() {
    let failure = reported(
        r#"{"error":"authentication","stage":"collect","http_status":403,"api_codes":[32]}"#,
    );
    assert_eq!(failure.code, ErrorCode::Authentication);
    assert_eq!(failure.detail.stage, "collect");
    assert_eq!(failure.detail.http_status, 403);
    assert_eq!(failure.detail.api_codes, [32]);
    assert!(
        failure
            .to_string()
            .contains("stage=collect http_status=403 api_codes=[32]")
    );
}

#[test]
fn unvalidated_reports_never_echo_helper_text() {
    for raw in [
        r#"{"error":"authentication"}"#,
        r#"{"error":"authentication_pending","stage":"collect"}"#,
        r#"{"error":"authentication","stage":"collect","http_status":99}"#,
        r#"{"error":"authentication","stage":"collect","http_status":600}"#,
        r#"{"error":"authentication","stage":"collect","api_codes":[-1]}"#,
        r#"{"error":"authentication","stage":"collect","api_codes":[65536]}"#,
        r#"{"error":"authentication","stage":"collect","api_codes":[1,2,3,4,5,6,7,8,9]}"#,
        r#"{"error":"authentication","stage":"collect","api_codes":["secret"]}"#,
        r#"{"error":"authentication","stage":"collect","message":"secret"}"#,
        r#"{"error":"authentication","stage":"secret"}"#,
        r#"{"error":"authentication","stage":"collect","error_name":"TypeError"}"#,
        r#"{"error":"collector_failed","stage":"collect","error_name":"secret"}"#,
        r#"{"error":"collector_failed","stage":"collect","error_name":"TypeError","error_code":"secret"}"#,
        r#"{"error":"secret","stage":"collect"}"#,
    ] {
        let failure = reported(raw);
        assert!(
            matches!(
                failure.code,
                ErrorCode::InvalidResponse | ErrorCode::CollectorFailed
            ),
            "{raw}"
        );
        assert!(!failure.to_string().contains("secret"), "{raw}");
    }
}

#[test]
fn unclassified_helper_failures_keep_stage_and_error_kind() {
    let failure = reported(
        r#"{"error":"collector_failed","stage":"app_shell","error_name":"TypeError","error_code":"ENOTFOUND","cooldown_seconds":0,"http_status":0,"api_codes":[]}"#,
    );
    assert_eq!(failure.code, ErrorCode::CollectorFailed);
    assert_eq!(failure.cooldown, Duration::ZERO);
    assert!(
        failure
            .to_string()
            .contains("stage=app_shell error_name=TypeError error_code=ENOTFOUND ")
    );
}

#[test]
fn empty_success_is_kept_and_missing_spaces_is_malformed() {
    assert!(matches!(decode(br#"{"spaces":[]}"#), Decoded::Spaces(spaces) if spaces.is_empty()));
    assert!(matches!(decode(b"{}"), Decoded::Malformed));
    assert!(matches!(decode(br#"{"spaces":null}"#), Decoded::Malformed));
}

fn shell(dir: &Path, first_mode: &str, limit: Duration) -> ProcessCollector {
    fs::write(dir.join("mode"), format!("{first_mode}\n")).expect("write mode");
    ProcessCollector {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), HELPER_SCRIPT.into()],
        dir: Some(dir.to_owned()),
        limit,
        resident: Mutex::default(),
    }
}

async fn helper_pid(collector: &ProcessCollector) -> String {
    let spaces = collector
        .collect(&cookies('a', 'b'), &["1".to_owned()])
        .await
        .expect("collect");
    assert_eq!(spaces.len(), 1);
    spaces.into_iter().next().expect("one space").space_id
}

#[tokio::test]
async fn a_resident_helper_is_reused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let collector = shell(dir.path(), "", Duration::from_secs(60));
    let first = helper_pid(&collector).await;
    assert_eq!(helper_pid(&collector).await, first);
    assert_eq!(helper_pid(&collector).await, first);
}

#[tokio::test]
async fn a_helper_that_exited_while_idle_is_replaced() {
    let dir = tempfile::tempdir().expect("tempdir");
    let collector = shell(dir.path(), "", Duration::from_secs(60));
    let first = helper_pid(&collector).await;
    {
        let mut resident = collector.resident.lock().await;
        let helper = resident.as_mut().expect("resident helper");
        helper.child.start_kill().expect("kill idle helper");
        helper.child.wait().await.expect("reap idle helper");
    }
    let replacement = helper_pid(&collector).await;
    assert_ne!(replacement, first);
    assert_eq!(helper_pid(&collector).await, replacement);
}

#[tokio::test]
async fn a_failed_helper_is_stopped_and_replaced() {
    for (mode, code, process, limit) in [
        (
            "garbage",
            ErrorCode::CollectorFailed,
            "signal: 9",
            Duration::from_secs(60),
        ),
        (
            "exit",
            ErrorCode::CollectorFailed,
            "exit status: 3",
            Duration::from_secs(60),
        ),
        ("hang", ErrorCode::Timeout, "", Duration::from_millis(100)),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let collector = shell(dir.path(), mode, limit);
        let failure = collector
            .collect(&cookies('a', 'b'), &["1".to_owned()])
            .await
            .expect_err(mode);
        assert_eq!(failure.code, code, "{mode}");
        assert!(
            failure.detail.process.contains(process),
            "{mode}: {}",
            failure.detail.process
        );
        assert!(collector.resident.lock().await.is_none(), "{mode}");
        let replacement = helper_pid(&collector).await;
        assert_eq!(helper_pid(&collector).await, replacement, "{mode}");
    }
}
