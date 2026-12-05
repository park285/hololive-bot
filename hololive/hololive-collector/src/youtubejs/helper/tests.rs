use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tempfile::TempDir;

use super::{Helper, RUNTIME_DIR_PREFIX};
use crate::youtubejs::{Config, DEFAULT_REQUEST_BODY_LIMIT, DEFAULT_RESPONSE_BODY_LIMIT};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/internal/runtime/youtubejs/testdata/fixture-helper.mjs"
);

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

async fn start(base: &Path, mode: &str) -> Result<Helper, super::StartError> {
    Helper::launch(&config(base), &["--mode", mode])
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
    first.close().await.expect("close first");
    second.close().await.expect("close second");
    assert_clean(base.path());
    assert!(decoy.exists());
}

#[tokio::test]
async fn graceful_close_reaps_without_a_kill() {
    let base = base();
    let helper = start(base.path(), "ready").await.expect("start");
    let health = helper.healthy().await.expect("healthy");
    assert_eq!((health.state.as_str(), health.max_inflight), ("READY", 4));
    helper.close().await.expect("close");
    assert_eq!(helper.forced_kills(), 0);
    assert!(helper.exited());
    assert!(helper.exit_status().expect("status").success());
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
    let (helper, _) = Helper::launch(&config, &["--mode", "ignore-term"])
        .await
        .expect("start");
    helper.close().await.expect("close");
    assert_eq!(helper.forced_kills(), 1);
    assert!(helper.exited());
    assert_clean(base.path());
}

#[tokio::test]
async fn closing_before_a_deadline_cuts_the_term_grace_short() {
    let base = base();
    let mut config = config(base.path());
    config.shutdown_timeout = Duration::from_secs(30);
    let (helper, _) = Helper::launch(&config, &["--mode", "ignore-term"])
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
    let error = helper.close().await.expect_err("exit status");
    assert_eq!(
        helper.exit_status().and_then(|status| status.code()),
        Some(7)
    );
    assert!(!error.cleanup_timed_out());
    assert_eq!(helper.forced_kills(), 0);
    assert_clean(base.path());
}

#[tokio::test]
async fn concurrent_closes_share_one_shutdown() {
    let base = base();
    let helper = start(base.path(), "ready").await.expect("start");
    let closed = tokio::join!(helper.close(), helper.close(), helper.close());
    assert_eq!(closed, (Ok(()), Ok(()), Ok(())));
    assert_eq!(helper.forced_kills(), 0);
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
    for (mode, message, code) in cases {
        let error = start(base.path(), mode).await.expect_err(mode);
        assert!(error.to_string().contains(message), "{mode}: {error}");
        assert_eq!(error.error().code().as_str(), code, "{mode}: {error}");
        assert!(error.cleanup().is_none(), "{mode}: {error}");
        assert_clean(base.path());
    }
}

#[tokio::test]
async fn the_heap_limit_reaches_node() {
    let base = base();
    let helper = start(base.path(), "require-heap-limit")
        .await
        .expect("start");
    helper.close().await.expect("close");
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
    let error = Helper::start(&config).await.expect_err("spawn");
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
        Helper::launch(&config, &["--mode", "ignore-term"]),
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
    let mut families = hololive_shared::exposition::Families::default();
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
    helper.close().await.expect("close");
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
    helper.close().await.expect("close");
    assert_clean(base.path());
}
