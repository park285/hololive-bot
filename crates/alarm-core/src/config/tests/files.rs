use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use envutil::Env;
use hololive_shared::failure::render;
use hololive_shared::settings::IrisSettings;
use tempfile::TempDir;

use super::super::RuntimeConfig;
use super::{load, production_env, rejection};

type Minutes = &'static [u16];
type Expected = Result<Minutes, &'static str>;

fn canonical_dir() -> (TempDir, PathBuf) {
    let dir = TempDir::new().expect("temp dir");
    let path = fs::canonicalize(dir.path()).expect("canonical temp dir");
    (dir, path)
}

fn write_mode(path: &Path, content: &str, mode: u32) -> String {
    fs::write(path, content).expect("write file");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
    path.to_string_lossy().into_owned()
}

fn iris(vars: &[(&str, &str)]) -> IrisSettings {
    let mut all = vec![
        ("APP_ENV", "development"),
        ("IRIS_BOT_TOKEN", "dummy-bot-token"),
    ];
    all.extend_from_slice(vars);
    IrisSettings::from_env(&Env::from_pairs(all)).expect("iris settings")
}

#[test]
fn cache_password_file_is_read_and_must_be_private() {
    let (_guard, dir) = canonical_dir();
    let private = write_mode(&dir.join("cache.pw"), "cache-secret\n", 0o600);
    let config = load(&[("CACHE_PASSWORD_FILE", &private)]).expect("private secret file");
    assert_eq!(config.cache.password.expose(), "cache-secret");
    for mode in [0o440, 0o640] {
        let group_readable = write_mode(
            &dir.join(format!("group-{mode:o}.pw")),
            "cache-secret\n",
            mode,
        );
        let config =
            load(&[("CACHE_PASSWORD_FILE", &group_readable)]).expect("group-readable secret file");
        assert_eq!(config.cache.password.expose(), "cache-secret");
    }
    for mode in [0o644, 0o604] {
        let loose = write_mode(
            &dir.join(format!("loose-{mode:o}.pw")),
            "cache-secret\n",
            mode,
        );
        let error = load(&[("CACHE_PASSWORD_FILE", &loose)]).expect_err("world-readable secret");
        assert!(
            render(&error).contains("load CACHE_PASSWORD"),
            "{}",
            render(&error)
        );
    }
}

#[test]
fn the_base_url_file_wins_and_its_host_must_be_allowed() {
    let (_guard, dir) = canonical_dir();
    let file = write_mode(&dir.join("base-url"), "https://iris.internal:3443\n", 0o644);
    let by_name = iris(&[
        ("IRIS_BASE_URL", "https://fallback.internal"),
        ("IRIS_BASE_URL_FILE", &file),
        ("IRIS_H3_SERVER_NAME", "iris.internal"),
    ]);
    assert_eq!(
        by_name.base_url().expect("server name"),
        "https://iris.internal:3443"
    );
    let by_list = iris(&[
        ("IRIS_BASE_URL_FILE", &file),
        (
            "IRIS_BASE_URL_ALLOWED_HOSTS",
            " other.internal , IRIS.internal. ",
        ),
    ]);
    assert_eq!(
        by_list.base_url().expect("allowed host"),
        "https://iris.internal:3443"
    );
    let foreign = iris(&[
        ("IRIS_BASE_URL_FILE", &file),
        ("IRIS_H3_SERVER_NAME", "other.internal"),
    ]);
    let error = render(&foreign.base_url().expect_err("foreign host"));
    assert!(
        error.contains("must match IRIS_H3_SERVER_NAME or IRIS_BASE_URL_ALLOWED_HOSTS"),
        "{error}"
    );
}

#[test]
fn base_url_file_contents_reject_dot_segments() {
    let (_guard, dir) = canonical_dir();
    let file = write_mode(
        &dir.join("base-url"),
        "https://iris.internal/a/%2e%2e/b",
        0o644,
    );
    let settings = iris(&[
        ("IRIS_BASE_URL_FILE", &file),
        ("IRIS_H3_SERVER_NAME", "iris.internal"),
    ]);
    let error = render(&settings.base_url().expect_err("dot segment"));
    assert!(error.contains("must not contain dot segments"), "{error}");
}

#[test]
fn production_checks_the_base_url_file_before_startup() {
    let (_guard, dir) = canonical_dir();
    let good = write_mode(&dir.join("base-url"), "https://iris.internal:3443", 0o644);
    let open = write_mode(&dir.join("open-url"), "https://iris.internal:3443", 0o666);
    let large = write_mode(&dir.join("large-url"), &" ".repeat(4097), 0o644);
    let link = dir.join("link-url");
    symlink(&good, &link).expect("symlink");
    let linked_parent = dir.join("linked-parent");
    symlink(&dir, &linked_parent).expect("parent symlink");
    let behind_link = linked_parent.join("base-url");
    let unclean = format!("{}/./base-url", dir.display());
    let with_file = |path: &str| {
        production_env(&[
            ("IRIS_BASE_URL_FILE", path),
            ("IRIS_H3_SERVER_NAME", "iris.internal"),
        ])
    };
    RuntimeConfig::load(&with_file(&good)).expect("regular 0644 file");
    for (path, want) in [
        (open.as_str(), "has insecure permissions 0666"),
        (&large, "is larger than 4096 bytes"),
        (&link.to_string_lossy(), "path must not contain a symlink"),
        (
            &behind_link.to_string_lossy(),
            "path must not contain a symlink",
        ),
        (&unclean, "path must be clean"),
    ] {
        let got = rejection(&with_file(path));
        assert!(got.contains(want), "{path}: {got}");
    }
}

#[test]
fn the_client_keeps_http1_to_loopback_probes_and_h3_needs_a_ca() {
    let loopback = iris(&[
        ("IRIS_BASE_URL", "http://127.0.0.1:3000"),
        ("IRIS_TRANSPORT", "http1"),
    ]);
    let client = loopback.client().expect("loopback http1 client");
    assert_eq!(client.base_url(), "http://127.0.0.1:3000");
    for vars in [
        &[
            ("IRIS_BASE_URL", "http://iris.internal:3000"),
            ("IRIS_TRANSPORT", "http1"),
        ][..],
        &[("IRIS_BASE_URL", "https://iris.internal:3443")][..],
    ] {
        let error = iris(vars).client().expect_err("client build must fail");
        assert!(
            render(&error).contains("build iris client"),
            "{}",
            render(&error)
        );
    }
}

#[test]
fn persisted_settings_override_the_configured_minutes() {
    let cases: [(&str, Expected); 8] = [
        (
            r#"{"alarmAdvanceMinutes":5,"targetMinutes":[1,10,3,10,-2]}"#,
            Ok(&[10, 3, 1]),
        ),
        (
            r#"{"alarmAdvanceMinutes":5,"targetMinutes":[7],"extra":true}"#,
            Ok(&[7]),
        ),
        (
            r#"{"targetMinutes":[5]}"#,
            Err("no positive alarmAdvanceMinutes"),
        ),
        (
            r#"{"alarmAdvanceMinutes":0,"targetMinutes":[5]}"#,
            Err("no positive alarmAdvanceMinutes"),
        ),
        (
            r#"{"alarmAdvanceMinutes":5}"#,
            Err("no positive targetMinutes"),
        ),
        (
            r#"{"alarmAdvanceMinutes":5,"targetMinutes":[0,-1]}"#,
            Err("no positive targetMinutes"),
        ),
        (
            r#"{"alarmAdvanceMinutes":5,"targetMinutes":[70000]}"#,
            Err("target minute 70000 exceeds 65535"),
        ),
        ("not json", Err("decode settings file")),
    ];
    for (content, want) in cases {
        let (_guard, dir) = canonical_dir();
        fs::write(dir.join("settings.json"), content).expect("settings");
        let dir = dir.to_string_lossy().into_owned();
        let got = load(&[
            ("SETTINGS_DIR", &dir),
            ("NOTIFICATION_ADVANCE_MINUTES", "2"),
        ])
        .map(|config| config.scheduler.target_minutes.as_slice().to_vec())
        .map_err(|error| render(&error));
        match (want, got) {
            (Ok(want), Ok(got)) => assert_eq!(got, want, "{content}"),
            (Err(want), Err(got)) => assert!(got.contains(want), "{content}: {got}"),
            (want, got) => panic!("{content}: want {want:?}, got {got:?}"),
        }
    }
}

#[test]
fn configured_minutes_apply_when_no_settings_file_exists() {
    let cases: [(&str, Minutes); 8] = [
        ("1", &[1]),
        ("0", &[5, 3, 1]),
        ("2", &[2, 1]),
        ("3", &[3, 1]),
        ("7", &[7, 3, 1]),
        ("-4,15", &[15, 3, 1]),
        ("10, 3,abc,10,1", &[10, 3, 1]),
        (" , ", &[5, 3, 1]),
    ];
    for (raw, want) in cases {
        let config = load(&[("NOTIFICATION_ADVANCE_MINUTES", raw)]).expect(raw);
        assert_eq!(config.scheduler.target_minutes.as_slice(), want, "{raw}");
    }
}

#[test]
fn an_inline_cache_password_is_trimmed() {
    let config = load(&[("CACHE_PASSWORD", " padded-fixture ")]).expect("inline cache password");
    assert_eq!(config.cache.password.expose(), "padded-fixture");
}
