#[cfg(test)]
mod leak {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use hololive_collector_youtubejs::{
        Config, DEFAULT_REQUEST_BODY_LIMIT, DEFAULT_RESPONSE_BODY_LIMIT, Helper,
    };

    const FIXTURE: &str = hololive_collector_youtubejs::FIXTURE_HELPER;
    const WARMUP: usize = 10;
    const CYCLES: usize = 100;

    #[derive(Debug, PartialEq, Eq)]
    struct Snapshot {
        fds: usize,
        children: usize,
        dirs: usize,
    }

    fn node() -> PathBuf {
        let path = std::env::var_os("PATH").expect("PATH is set");
        std::env::split_paths(&path)
            .map(|dir| dir.join("node"))
            .find(|candidate| candidate.is_file())
            .expect("node is on PATH for the youtube.js helper tests")
    }

    fn count(dir: impl AsRef<Path>) -> usize {
        std::fs::read_dir(dir).expect("listable").count()
    }

    fn children() -> usize {
        std::fs::read_dir("/proc/self/task")
            .expect("tasks")
            .map(|task| {
                let path = task.expect("task").path().join("children");
                std::fs::read_to_string(path)
                    .expect("children")
                    .split_whitespace()
                    .count()
            })
            .sum()
    }

    fn snapshot(base: &Path) -> Snapshot {
        Snapshot {
            fds: count("/proc/self/fd"),
            children: children(),
            dirs: count(base),
        }
    }

    async fn cycle(config: &Config) {
        let (helper, _) =
            Helper::start_before(config, tokio::time::Instant::now() + config.startup_timeout)
                .await
                .expect("start");
        helper.healthy().await.expect("healthy");
        helper
            .close_before(tokio::time::Instant::now() + Duration::from_secs(10))
            .await
            .expect("close");
        assert!(helper.exited());
    }

    async fn cycles(config: &Config, total: usize) {
        for _ in 0..total {
            cycle(config).await;
        }
        for _ in 0..100 {
            if children() == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn helper_cycles_leak_no_fds_children_or_dirs() {
        let base = tempfile::Builder::new()
            .prefix("yjs")
            .tempdir()
            .expect("short base");
        let config = Config {
            node_path: node(),
            script_path: PathBuf::from(FIXTURE),
            runtime_base_dir: Some(base.path().to_path_buf()),
            startup_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(5),
            health_timeout: Duration::from_secs(1),
            shutdown_timeout: Duration::from_secs(3),
            request_body_limit: DEFAULT_REQUEST_BODY_LIMIT,
            response_body_limit: DEFAULT_RESPONSE_BODY_LIMIT,
            max_inflight: 4,
            limiter: None,
        };
        cycles(&config, WARMUP).await;
        let before = snapshot(base.path());
        cycles(&config, CYCLES).await;
        assert_eq!(snapshot(base.path()), before);
        assert_eq!(before.dirs, 0);
    }
}
