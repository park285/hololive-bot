use std::ffi::OsString;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{Config, helper_env};
use crate::youtubejs::{
    DEFAULT_MAX_INFLIGHT, DEFAULT_REQUEST_BODY_LIMIT, DEFAULT_RESPONSE_BODY_LIMIT,
};

fn config(dir: &Path) -> Config {
    let node = dir.join("node");
    let script = dir.join("server.mjs");
    std::fs::write(&node, "").expect("node");
    std::fs::write(&script, "").expect("script");
    Config {
        node_path: node,
        script_path: script,
        runtime_base_dir: Some(dir.to_path_buf()),
        startup_timeout: Duration::from_secs(1),
        request_timeout: Duration::from_secs(1),
        health_timeout: Duration::from_secs(1),
        shutdown_timeout: Duration::from_secs(1),
        request_body_limit: DEFAULT_REQUEST_BODY_LIMIT,
        response_body_limit: DEFAULT_RESPONSE_BODY_LIMIT,
        max_inflight: DEFAULT_MAX_INFLIGHT,
        limiter: None,
    }
}

fn rejected(config: &Config) -> String {
    let error = config.resolve().expect_err("invalid config");
    assert_eq!(error.code().as_str(), "configuration_error", "{error}");
    error.to_string()
}

#[test]
fn helper_files_must_be_clean_absolute_regular_files() {
    let dir = tempfile::tempdir().expect("dir");
    let base = config(dir.path());
    let resolved = base.resolve().expect("valid");
    assert_eq!(
        resolved.node,
        std::fs::canonicalize(&base.node_path).expect("canonical")
    );
    let link = dir.path().join("node-link");
    symlink(&base.node_path, &link).expect("link");
    let linked = Config {
        node_path: link,
        ..base.clone()
    };
    assert_eq!(
        linked.resolve().expect("symlink resolves").node,
        resolved.node
    );
    let cases: [(PathBuf, &str); 5] = [
        (PathBuf::new(), "node binary is not configured"),
        (
            PathBuf::from("node"),
            "node binary path must be absolute and clean",
        ),
        (
            dir.path().join("x/../node"),
            "node binary path must be absolute and clean",
        ),
        (dir.path().join("missing"), "resolve node binary path: "),
        (
            dir.path().to_path_buf(),
            "node binary path is not a regular file",
        ),
    ];
    for (path, message) in cases {
        let message_seen = rejected(&Config {
            node_path: path,
            ..base.clone()
        });
        assert!(message_seen.starts_with(message), "{message_seen}");
    }
    let unclean = format!("{}//server.mjs", dir.path().display());
    let message = rejected(&Config {
        script_path: unclean.into(),
        ..base
    });
    assert_eq!(message, "helper script path must be absolute and clean");
}

fn assert_rejections(cases: impl IntoIterator<Item = (Config, &'static str)>) {
    for (config, message) in cases {
        assert_eq!(rejected(&config), message);
    }
}

#[test]
fn limits_are_bounded() {
    let dir = tempfile::tempdir().expect("dir");
    let base = config(dir.path());
    let inflight = "max inflight must be between 1 and 64";
    let body = "body limits must be positive";
    assert_rejections([
        (
            Config {
                max_inflight: 0,
                ..base.clone()
            },
            inflight,
        ),
        (
            Config {
                max_inflight: 65,
                ..base.clone()
            },
            inflight,
        ),
        (
            Config {
                request_body_limit: 0,
                ..base.clone()
            },
            body,
        ),
        (
            Config {
                response_body_limit: 0,
                ..base.clone()
            },
            body,
        ),
    ]);
    assert!(
        Config {
            max_inflight: 64,
            ..base
        }
        .resolve()
        .is_ok()
    );
}

#[test]
fn timeouts_are_bounded() {
    let dir = tempfile::tempdir().expect("dir");
    let base = config(dir.path());
    let positive = "startup, health and shutdown timeouts must be positive";
    assert_rejections([
        (
            Config {
                request_timeout: Duration::from_micros(999),
                ..base.clone()
            },
            "request timeout must be at least 1ms",
        ),
        (
            Config {
                startup_timeout: Duration::ZERO,
                ..base.clone()
            },
            positive,
        ),
        (
            Config {
                health_timeout: Duration::ZERO,
                ..base.clone()
            },
            positive,
        ),
        (
            Config {
                shutdown_timeout: Duration::ZERO,
                ..base.clone()
            },
            positive,
        ),
    ]);
    assert!(
        Config {
            request_timeout: Duration::from_millis(1),
            ..base
        }
        .resolve()
        .is_ok()
    );
}

#[test]
fn runtime_base_must_be_a_real_directory() {
    let dir = tempfile::tempdir().expect("dir");
    let base = config(dir.path());
    let regular = dir.path().join("regular");
    std::fs::write(&regular, "keep").expect("regular");
    let target = dir.path().join("target");
    std::fs::create_dir(&target).expect("target");
    let link = dir.path().join("link");
    symlink(&target, &link).expect("link");
    let cases = [
        (regular.clone(), "runtime base dir must be a directory"),
        (link.clone(), "runtime base dir must not be a symlink"),
        (dir.path().join("missing"), "inspect runtime base dir: "),
        (target.join(".."), "runtime base dir path must be clean"),
    ];
    for (path, message) in cases {
        let seen = rejected(&Config {
            runtime_base_dir: Some(path),
            ..base.clone()
        });
        assert!(seen.starts_with(message), "{seen}");
    }
    assert!(
        std::fs::symlink_metadata(&regular)
            .expect("regular kept")
            .is_file()
    );
    assert!(
        std::fs::symlink_metadata(&link)
            .expect("link kept")
            .is_symlink()
    );
    let defaulted = Config {
        runtime_base_dir: None,
        ..base
    };
    assert_eq!(
        defaulted.resolve().expect("default base").base,
        std::env::temp_dir().components().collect::<PathBuf>()
    );
}

#[test]
fn helper_env_keeps_only_the_allowlist() {
    let parent = [
        ("PATH", "/usr/bin"),
        ("HOME", "/tmp"),
        ("TZ", "Asia/Seoul"),
        ("POSTGRES_PASSWORD", "x"),
        ("API_SECRET_KEY", "x"),
        ("METRICS_API_KEY", "x"),
        ("HOLODEX_API_KEY", "x"),
        ("YOUTUBEJS_NODE", "/usr/local/bin/node"),
        ("YOUTUBEJS_SOCKET", "/tmp/foreign.sock"),
        ("NODE_OPTIONS", "--require=/tmp/x.js"),
    ]
    .map(|(key, value)| (OsString::from(key), OsString::from(value)));
    let kept: Vec<String> = helper_env(parent)
        .into_iter()
        .map(|(key, value)| format!("{}={}", key.display(), value.display()))
        .collect();
    assert_eq!(kept, ["PATH=/usr/bin", "HOME=/tmp", "TZ=Asia/Seoul"]);
}
