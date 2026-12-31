use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tempfile::TempDir;

use super::{Helper, RUNTIME_DIR_PREFIX};
use crate::{Config, DEFAULT_REQUEST_BODY_LIMIT, DEFAULT_RESPONSE_BODY_LIMIT};

const FIXTURE: &str = crate::FIXTURE_HELPER;

fn node() -> PathBuf {
    let path = std::env::var_os("PATH").expect("PATH is set");
    std::env::split_paths(&path)
        .map(|dir| dir.join("node"))
        .find(|candidate| candidate.is_file())
        .expect("node is on PATH for the youtube.js helper tests")
}

fn base() -> TempDir {
    tempfile::Builder::new()
        .prefix("yjs")
        .tempdir()
        .expect("short base")
}

fn config(base: &Path) -> Config {
    Config {
        node_path: node(),
        script_path: PathBuf::from(FIXTURE),
        runtime_base_dir: Some(base.to_path_buf()),
        startup_timeout: Duration::from_secs(15),
        request_timeout: Duration::from_secs(5),
        health_timeout: Duration::from_secs(1),
        shutdown_timeout: Duration::from_secs(3),
        request_body_limit: DEFAULT_REQUEST_BODY_LIMIT,
        response_body_limit: DEFAULT_RESPONSE_BODY_LIMIT,
        max_inflight: 4,
        limiter: None,
    }
}

fn test_deadline() -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_secs(30)
}

async fn start(base: &Path, mode: &str) -> Result<Helper, super::StartError> {
    Helper::launch(&config(base), &["--mode", mode], test_deadline())
        .await
        .map(|(helper, _)| helper)
}

fn residue(base: &Path) -> Vec<String> {
    std::fs::read_dir(base)
        .expect("base")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.starts_with(RUNTIME_DIR_PREFIX))
        .collect()
}

fn assert_clean(base: &Path) {
    assert_eq!(residue(base), Vec::<String>::new());
}

fn assert_private(helper: &Helper) {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    let dir = std::fs::symlink_metadata(&helper.runtime.path).expect("runtime");
    assert!(dir.is_dir());
    assert_eq!(dir.permissions().mode() & 0o777, 0o700);
    let socket = std::fs::symlink_metadata(helper.runtime.socket()).expect("socket");
    assert!(socket.file_type().is_socket());
    assert_eq!(socket.permissions().mode() & 0o077, 0);
}

#[tokio::test]
async fn helpers_get_private_runtime_dirs_and_leave_none_behind() {
    let base = base();
    let decoy = base.path().join("youtubejs-community.sock");
    std::fs::write(&decoy, "foreign").expect("decoy");
    let first = start(base.path(), "ready").await.expect("first");
    let second = start(base.path(), "ready").await.expect("second");
    assert_ne!(first.runtime.path, second.runtime.path);
    assert_private(&first);
    assert_private(&second);
    first
        .close_before(test_deadline())
        .await
        .expect("close first");
    second
        .close_before(test_deadline())
        .await
        .expect("close second");
    assert_clean(base.path());
    assert!(decoy.exists());
}

#[tokio::test]
async fn graceful_close_reaps_without_a_kill() {
    let base = base();
    let helper = start(base.path(), "ready").await.expect("start");
    let health = helper.healthy().await.expect("healthy");
    assert_eq!((health.state.as_str(), health.max_inflight), ("READY", 4));
    helper.close_before(test_deadline()).await.expect("close");
    assert_eq!(helper.forced_kills(), 0);
    assert!(helper.exited());
    assert!(helper.exit_status().expect("status").success());
    let late = helper
        .close_before(tokio::time::Instant::now())
        .await
        .expect_err("expired");
    assert!(late.cleanup_timed_out());
    helper
        .close_before(test_deadline())
        .await
        .expect("cached success");
    assert_clean(base.path());
    let error = helper.healthy().await.expect_err("exited");
    assert_eq!(
        (error.code().as_str(), error.to_string().as_str()),
        ("collection_failed", "youtube.js helper exited")
    );
}

#[tokio::test]
async fn helpers_ignoring_term_are_killed() {
    let base = base();
    let mut config = config(base.path());
    config.shutdown_timeout = Duration::from_millis(200);
    let (helper, _) = Helper::launch(&config, &["--mode", "ignore-term"], test_deadline())
        .await
        .expect("start");
    helper.close_before(test_deadline()).await.expect("close");
    assert_eq!(helper.forced_kills(), 1);
    assert!(helper.exited());
    assert_clean(base.path());
}

#[tokio::test]
async fn closing_before_a_deadline_cuts_the_term_grace_short() {
    let base = base();
    let mut config = config(base.path());
    config.shutdown_timeout = Duration::from_secs(30);
    let (helper, _) = Helper::launch(&config, &["--mode", "ignore-term"], test_deadline())
        .await
        .expect("start");
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
    helper.close_before(deadline).await.expect("close");
    assert!(tokio::time::Instant::now() <= deadline);
    assert_eq!(helper.forced_kills(), 1);
    assert!(helper.exited());
    assert_clean(base.path());
}

#[tokio::test]
async fn close_reports_a_failing_exit_status() {
    let base = base();
    let helper = start(base.path(), "exit-error-on-term")
        .await
        .expect("start");
    let error = helper
        .close_before(test_deadline())
        .await
        .expect_err("exit status");
    assert_eq!(
        helper.exit_status().and_then(|status| status.code()),
        Some(7)
    );
    assert!(!error.cleanup_timed_out());
    let late = helper
        .close_before(tokio::time::Instant::now())
        .await
        .expect_err("expired");
    assert!(late.cleanup_timed_out());
    assert!(late.to_string().contains("exit status: 7"));
    assert_eq!(helper.forced_kills(), 0);
    assert_clean(base.path());
}

#[tokio::test]
async fn first_late_close_reports_an_already_recorded_exit_only_when_requested() {
    let base = base();
    let helper = start(base.path(), "exit-error-on-term")
        .await
        .expect("start");
    helper
        .process
        .signal(super::Signal::TERM)
        .expect("terminate");
    tokio::time::timeout_at(test_deadline(), helper.done())
        .await
        .expect("exit");
    for report_exit in [true, false] {
        let error = helper
            .close_by(tokio::time::Instant::now(), report_exit)
            .await
            .expect_err("late");
        assert!(error.cleanup_timed_out());
        assert_eq!(error.to_string().contains("exit status: 7"), report_exit);
    }
    helper
        .close_before(test_deadline())
        .await
        .expect_err("exit status");
    assert_clean(base.path());
}

#[tokio::test]
async fn concurrent_closes_share_one_shutdown() {
    let base = base();
    let helper = start(base.path(), "ready").await.expect("start");
    let closed = tokio::join!(
        helper.close_before(test_deadline()),
        helper.close_before(test_deadline()),
        helper.close_before(test_deadline())
    );
    assert_eq!(closed, (Ok(()), Ok(()), Ok(())));
    assert_eq!(helper.forced_kills(), 0);
    assert_clean(base.path());
}

#[tokio::test]
async fn a_short_waiter_times_out_without_interrupting_shutdown() {
    let base = base();
    let mut config = config(base.path());
    config.shutdown_timeout = Duration::from_millis(500);
    let (helper, _) = Helper::launch(&config, &["--mode", "ignore-term"], test_deadline())
        .await
        .expect("start");
    let short = async {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(25);
        let error = helper
            .close_before(deadline)
            .await
            .expect_err("short deadline");
        assert!(error.cleanup_timed_out());
        assert!(!helper.exited());
    };
    let (closed, ()) = tokio::join!(biased; helper.close_before(test_deadline()), short);
    closed.expect("original shutdown");
    assert_eq!(helper.forced_kills(), 1);
    assert!(helper.exited());
    assert_clean(base.path());
}

#[tokio::test]
async fn a_long_waiter_resumes_reaping_after_the_short_initializer_is_cancelled() {
    let base = base();
    let helper = start(base.path(), "ignore-term").await.expect("start");
    let mut long = std::pin::pin!(helper.close_before(test_deadline()));
    {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        let mut short = std::pin::pin!(helper.close_before(deadline));
        tokio::select! {
            biased;
            result = &mut short => panic!("unexpected short completion: {result:?}"),
            result = &mut long => panic!("unexpected long completion: {result:?}"),
            () = std::future::ready(()) => {}
        }
        assert_eq!(helper.forced_kills(), 1);
        assert!(!helper.exited());
    }
    long.await.expect("resume reaping");
    assert!(helper.exited());
    assert_eq!(helper.forced_kills(), 1);
    assert_clean(base.path());
}

#[tokio::test]
async fn startup_health_failure_preserves_the_recorded_exit() {
    let base = base();
    let error = start(base.path(), "exit-on-health")
        .await
        .expect_err("health");
    assert_eq!(error.error().code().as_str(), "collection_failed");
    assert_eq!(error.to_string().matches("exit status: 7").count(), 1);
    assert!(!error.cleanup().expect("exit").cleanup_timed_out());
    assert_clean(base.path());
}

#[tokio::test]
async fn a_short_close_preserves_the_exit_when_the_watcher_is_late() {
    use rustix::process::{WaitId, WaitIdOptions, waitid};

    let base = base();
    let helper = start(base.path(), "exit-error-on-term")
        .await
        .expect("start");
    helper
        .process
        .signal(super::Signal::TERM)
        .expect("terminate");
    let end = Instant::now() + Duration::from_secs(5);
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    loop {
        if let Some(status) = waitid(WaitId::Pid(helper.process.pid), options).expect("waitid") {
            assert_eq!(status.exit_status(), Some(7));
            break;
        }
        assert!(Instant::now() < end, "helper did not exit");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!helper.exited());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    let error = helper.close_before(deadline).await.expect_err("exit");
    assert_eq!(helper.forced_kills(), 1);
    assert!(!error.cleanup_timed_out());
    assert_eq!(error.to_string().matches("exit status: 7").count(), 1);
    assert_clean(base.path());
}

#[tokio::test]
async fn startup_failures_clean_up() {
    let base = base();
    let cases = [
        (
            "insecure",
            "socket permits group or other access",
            "collection_internal_invariant",
        ),
        ("reject-bootstrap", "", "helper_protocol_mismatch"),
        (
            "exit-now",
            "exited before ready",
            "collection_internal_invariant",
        ),
    ];
    let config = config(base.path());
    for (mode, message, code) in cases {
        let error = Helper::launch(&config, &["--mode", mode], test_deadline())
            .await
            .expect_err(mode);
        assert!(error.to_string().contains(message), "{mode}: {error}");
        assert_eq!(error.error().code().as_str(), code, "{mode}: {error}");
        assert!(error.cleanup().is_none(), "{mode}: {error}");
        if mode == "exit-now" {
            assert_eq!(error.to_string().matches("exit status: 1").count(), 1);
        }
        assert_clean(base.path());
    }
}

#[tokio::test]
async fn expired_startup_deadline_precedes_path_resolution() {
    let base = base();
    let mut config = config(base.path());
    config.node_path = base.path().join("missing");
    let error = Helper::start_before(&config, tokio::time::Instant::now())
        .await
        .expect_err("deadline");
    assert_eq!(error.error().code().as_str(), "collection_timeout");
    assert!(error.cleanup().is_none());
    assert_clean(base.path());
}

#[tokio::test(start_paused = true)]
async fn startup_deadline_does_not_claim_cleanup_on_drop() {
    let base = base();
    let config = config(base.path());
    let deadline = tokio::time::Instant::now()
        .checked_add(Duration::from_millis(5))
        .expect("deadline");
    let error = Helper::start_before(&config, deadline)
        .await
        .expect_err("deadline before socket poll");
    assert!(deadline.elapsed() < Duration::from_millis(20));
    assert!(error.to_string().contains("startup deadline elapsed"));
    assert_eq!(error.error().code().as_str(), "collection_timeout");
    assert!(error.cleanup().expect("cleanup").cleanup_timed_out());
    assert!(error.to_string().ends_with("; cleanup: CLEANUP_TIMED_OUT"));
    assert_clean(base.path());
}

#[tokio::test]
async fn local_startup_timeout_still_leaves_time_for_cleanup() {
    let base = base();
    let mut config = config(base.path());
    config.startup_timeout = Duration::from_millis(1);
    let deadline = tokio::time::Instant::now()
        .checked_add(Duration::from_secs(15))
        .expect("deadline");
    let error = Helper::start_before(&config, deadline)
        .await
        .expect_err("local timeout before socket poll");
    assert!(
        error
            .to_string()
            .contains("youtube.js helper startup exceeded")
    );
    assert_eq!(error.error().code().as_str(), "collection_timeout");
    assert!(
        !error
            .cleanup()
            .is_some_and(super::CloseError::cleanup_timed_out)
    );
    assert_clean(base.path());
}

#[tokio::test]
async fn the_heap_limit_reaches_node() {
    let base = base();
    let helper = start(base.path(), "require-heap-limit")
        .await
        .expect("start");
    helper.close_before(test_deadline()).await.expect("close");
}

#[tokio::test]
async fn unusable_paths_fail_before_spawning() {
    let base = base();
    let long = base.path().join("a".repeat(80));
    std::fs::create_dir(&long).expect("long");
    let error = start(&long, "ready").await.expect_err("long path");
    assert!(error.to_string().contains("exceeds 100 bytes"), "{error}");
    assert_clean(&long);
    let not_node = base.path().join("not-node");
    std::fs::write(&not_node, "#!not-a-binary\n").expect("not node");
    let started = Instant::now();
    let mut config = config(base.path());
    config.node_path = not_node;
    let error = Helper::start_before(&config, test_deadline())
        .await
        .expect_err("spawn");
    assert!(
        error
            .to_string()
            .contains("start youtube.js helper process"),
        "{error}"
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_clean(base.path());
}

fn alive(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        !stat
            .rsplit_once(") ")
            .is_some_and(|(_, rest)| rest.starts_with('Z'))
    })
}

async fn gone(pid: i32) -> bool {
    for _ in 0..100 {
        if !alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn dropped_helpers_are_killed_and_removed() {
    let base = base();
    let helper = start(base.path(), "ignore-term").await.expect("start");
    let pid = helper.pid();
    drop(helper);
    assert_clean(base.path());
    assert!(gone(pid).await);
    let config = config(base.path());
    let abandoned = tokio::time::timeout(
        Duration::from_millis(5),
        Helper::launch(&config, &["--mode", "ignore-term"], test_deadline()),
    )
    .await;
    assert!(abandoned.is_err());
    assert_clean(base.path());
}

const PROOF: &str = "# HELP youtubejs_helper_health_scrape_success Whether the YouTube.js helper /health response was read and decoded at scrape time.
# TYPE youtubejs_helper_health_scrape_success gauge
youtubejs_helper_health_scrape_success 1
# HELP youtubejs_po_proof_attached_total PO tokens the helper attached to player requests since helper start.
# TYPE youtubejs_po_proof_attached_total counter
youtubejs_po_proof_attached_total 5
# HELP youtubejs_po_proof_bootstrap_attempts_total PO issuer bootstrap attempts since helper start.
# TYPE youtubejs_po_proof_bootstrap_attempts_total counter
youtubejs_po_proof_bootstrap_attempts_total 3
# HELP youtubejs_po_proof_bootstrap_successes_total Successful PO issuer bootstraps since helper start.
# TYPE youtubejs_po_proof_bootstrap_successes_total counter
youtubejs_po_proof_bootstrap_successes_total 1
# HELP youtubejs_po_proof_last_error Last PO issuance error code reported by the helper; absent when cleared.
# TYPE youtubejs_po_proof_last_error gauge
youtubejs_po_proof_last_error{code=\"challenge_structure\"} 1
# HELP youtubejs_po_proof_minted_total PO tokens minted since helper start.
# TYPE youtubejs_po_proof_minted_total counter
youtubejs_po_proof_minted_total 2
# HELP youtubejs_po_proof_state Current PO issuance state reported by the helper; NONE means no issuance controller exists yet.
# TYPE youtubejs_po_proof_state gauge
youtubejs_po_proof_state{state=\"NONE\"} 0
youtubejs_po_proof_state{state=\"COLD\"} 0
youtubejs_po_proof_state{state=\"WARMING\"} 0
youtubejs_po_proof_state{state=\"READY\"} 0
youtubejs_po_proof_state{state=\"UNAVAILABLE\"} 1
youtubejs_po_proof_state{state=\"EXPIRED\"} 0
youtubejs_po_proof_state{state=\"STOPPED\"} 0
# HELP youtubejs_po_proof_upstream_requests_total Upstream requests made by PO issuance since helper start.
# TYPE youtubejs_po_proof_upstream_requests_total counter
youtubejs_po_proof_upstream_requests_total 4
";

async fn proof(helper: &Helper) -> String {
    let mut families = hololive_shared::metrics::Families::default();
    helper.export_proof(&mut families).await;
    String::from_utf8(families.render()).expect("utf8")
}

#[tokio::test]
async fn proof_metrics_follow_the_helper_health() {
    let base = base();
    let helper = start(base.path(), "proof-unavailable")
        .await
        .expect("start");
    assert_eq!(proof(&helper).await, PROOF);
    helper.close_before(test_deadline()).await.expect("close");
    assert_eq!(
        proof(&helper).await,
        "# HELP youtubejs_helper_health_scrape_success Whether the YouTube.js helper /health response was read and decoded at scrape time.\n# TYPE youtubejs_helper_health_scrape_success gauge\nyoutubejs_helper_health_scrape_success 0\n"
    );
    assert_clean(base.path());
}

fn attached(text: &str) -> &str {
    text.lines()
        .find(|line| line.starts_with("youtubejs_po_proof_attached_total "))
        .expect("attached counter")
}

#[tokio::test]
async fn concurrent_scrapes_share_one_helper_health_read() {
    let base = base();
    let helper = start(base.path(), "counted-proof").await.expect("start");
    let (first, second, third) = tokio::join!(proof(&helper), proof(&helper), proof(&helper));
    assert_eq!(attached(&first), attached(&second));
    assert_eq!(attached(&second), attached(&third));
    let later = proof(&helper).await;
    assert_ne!(attached(&later), attached(&first));
    helper.close_before(test_deadline()).await.expect("close");
    assert_clean(base.path());
}

impl Helper {
    pub(super) const fn pid(&self) -> i32 {
        self.process.pid.as_raw_nonzero().get()
    }
}
