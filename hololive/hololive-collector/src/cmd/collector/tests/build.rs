use std::error::Error;
use std::fs;
use std::io::ErrorKind;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hololive_dbtest::TestDatabase;
use hololive_shared::failure::{Failure, render};
use hololive_shared::health::Health;
use tempfile::TempDir;
use tokio::time::Instant;

use super::super::{Startup, build, finish_build};
use super::env;
use crate::config::RuntimeConfig;
use crate::runtime::app::Runtime;
use crate::runtime::tests::app::{postgres, runtime_config};

const BUDGET: Duration = Duration::from_secs(10);

struct Fixture {
    dir: TempDir,
    config: RuntimeConfig,
}

impl Fixture {
    fn new(database: &TestDatabase, mode: &str) -> Self {
        let dir = TempDir::new().expect("test home");
        let mut config = runtime_config(dir.path());
        config.postgres = postgres(database);
        let limits = &mut config.collector.limits;
        let script = dir.path().join("node");
        let wrapper = format!(
            r#"#!/bin/sh
printf '%s\n%s\n' "$$" "$4" > "$0.started"
exec '{}' "$@" --mode {mode}
"#,
            limits.youtubejs_node_path
        );
        fs::write(&script, wrapper).expect("helper launcher");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("executable");
        limits.youtubejs_node_path = script.to_string_lossy().into_owned();
        limits.youtubejs_shutdown_timeout = Duration::from_secs(30);
        Self { dir, config }
    }

    async fn build(&self, timeout: Duration) -> Result<Runtime, Failure> {
        let startup = Startup {
            timeout,
            wait_for_database: true,
        };
        build(
            &env(&[]),
            &self.config,
            Arc::new(Health::new("test")),
            startup,
        )
        .await
    }

    fn assert_clean(&self) {
        let record =
            fs::read_to_string(self.dir.path().join("node.started")).expect("helper started");
        let (pid, socket) = record.split_once('\n').expect("launch record");
        let pid = pid.parse::<u32>().expect("pid");
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "child not reaped"
        );
        let runtime = Path::new(socket.trim_end()).parent().expect("socket dir");
        assert!(!runtime.exists(), "leaked {runtime:?}");
    }
}

#[tokio::test]
async fn invalid_provider_precedes_helper_start() {
    let db = TestDatabase::blank().await;
    let mut fixture = Fixture::new(&db, "ready");
    fixture.config.holodex.base_url = "invalid".to_owned();
    fixture.config.postgres.port = -1;
    let error = fixture.build(BUDGET).await.err().expect("invalid URL");
    assert!(
        render(&error).contains("build holodex collector client"),
        "{error:?}"
    );
    assert!(!fixture.dir.path().join("node.started").exists());
}

#[tokio::test]
async fn metrics_bind_failure_keeps_the_helper_exit_status() {
    let db = TestDatabase::blank().await;
    let mut fixture = Fixture::new(&db, "exit-error-on-term");
    let occupied = TcpListener::bind("127.0.0.1:0").expect("reserve port");
    fixture.config.server.metrics_addr = occupied.local_addr().expect("metrics").to_string();
    let error = fixture.build(BUDGET).await.err().expect("bind failure");
    let message = render(&error);
    assert!(message.contains("metrics server: listen"), "{message}");
    assert!(
        message.contains("close youtube.js helper: youtube.js helper exit status: 7"),
        "{message}"
    );
    let mut source: &(dyn Error + 'static) = &error;
    while let Some(cause) = source.source() {
        source = cause;
    }
    assert_eq!(
        source
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind),
        Some(ErrorKind::AddrInUse)
    );
    fixture.assert_clean();
}

#[tokio::test]
async fn wrong_grade_role_bounds_term_resistant_helper_cleanup() {
    let db = TestDatabase::blank().await;
    let mut fixture = Fixture::new(&db, "ignore-term");
    fixture.config.collector.policy.event_grade_enabled = true;
    let started = Instant::now();
    let timeout = Duration::from_secs(3);
    let error = fixture.build(timeout).await.err().expect("role mismatch");
    let message = render(&error);
    assert!(
        message.contains("verify event grade session: event grade collection requires"),
        "{message}"
    );
    assert!(started.elapsed() < timeout, "{message}");
    assert!(!message.contains("CLEANUP_TIMED_OUT"), "{message}");
    fixture.assert_clean();
}

#[tokio::test]
async fn x_timeline_without_its_claim_function_fails_the_build_and_cleans_up() {
    let db = TestDatabase::blank().await;
    let mut fixture = Fixture::new(&db, "ready");
    fixture.config.collector.limits.x_timeline_secret_file =
        "/run/hololive-bot/x-timeline/cookies.json".to_owned();
    let error = fixture.build(BUDGET).await.err().expect("claim check");
    let message = render(&error);
    assert!(
        message.contains("verify X timeline session: X timeline collection is unavailable"),
        "{message}"
    );
    fixture.assert_clean();
}

#[tokio::test]
async fn stalled_database_uses_the_build_deadline_without_starting_a_helper() {
    let db = TestDatabase::blank().await;
    let mut fixture = Fixture::new(&db, "ready");
    let stalled = TcpListener::bind("127.0.0.1:0").expect("stall");
    fixture.config.postgres.host = "127.0.0.1".into();
    fixture.config.postgres.port = i64::from(stalled.local_addr().expect("addr").port());
    let started = Instant::now();
    let error = fixture
        .build(Duration::from_millis(150))
        .await
        .err()
        .expect("timeout");
    let message = render(&error);
    assert!(
        message.contains("initialize collector database"),
        "{message}"
    );
    assert!(message.contains("150ms startup timeout"), "{message}");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!fixture.dir.path().join("node.started").exists());
}

#[tokio::test]
async fn a_late_runtime_is_closed_without_extending_the_budget() {
    let db = TestDatabase::new().await;
    let fixture = Fixture::new(&db, "ready");
    let runtime = fixture.build(BUDGET).await.expect("build");
    let addr = runtime.metrics_addr().expect("metrics");
    let error = tokio::time::timeout(
        Duration::from_secs(1),
        finish_build(Ok(runtime), Instant::now(), BUDGET),
    )
    .await
    .expect("expired startup must not start a new shutdown grace")
    .err()
    .expect("late");
    let message = render(&error);
    assert!(message.contains("startup timeout"), "{message}");
    assert!(
        message.contains("close youtube.js helper: CLEANUP_TIMED_OUT"),
        "{message}"
    );
    TcpListener::bind(addr).expect("released metrics");
    tokio::time::timeout(Duration::from_secs(2), async {
        let record = fs::read_to_string(fixture.dir.path().join("node.started")).expect("pid");
        let pid = record.lines().next().expect("pid");
        while Path::new(&format!("/proc/{pid}")).exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("child reaped");
    fixture.assert_clean();
}
