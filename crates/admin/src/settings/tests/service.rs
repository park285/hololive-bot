use std::assert_matches;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use hololive_shared::alarmtiming::{Settings, read_settings};
use tempfile::TempDir;

use crate::settings::{Error, Service};

fn settings(advance: i64, targets: &[i64]) -> Settings {
    Settings {
        alarm_advance_minutes: advance,
        target_minutes: targets.to_vec(),
    }
}

fn open(path: &Path, defaults: &Settings) -> Service {
    Service::with_defaults(path.to_path_buf(), defaults).expect("settings service")
}

fn temp() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.json");
    (dir, path)
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

#[test]
fn defaults_load_and_updates_persist_across_reloads() {
    let (_dir, path) = temp();
    let defaults = settings(5, &[]);
    let service = open(&path, &defaults);

    assert_eq!(service.get(), settings(5, &[5, 3, 1]));
    service.update(&settings(12, &[12, 3, 1])).expect("update");

    assert_eq!(service.get(), settings(12, &[12, 3, 1]));
    assert_eq!(open(&path, &defaults).get(), settings(12, &[12, 3, 1]));
}

#[test]
fn update_creates_missing_parent_directories_and_writes_go_bytes() {
    let root = tempfile::tempdir().expect("tempdir");
    let path = root.path().join("a").join("b").join("settings.json");
    let service = open(&path, &settings(9, &[]));

    service.update(&settings(7, &[7, 3, 1])).expect("update");

    assert_eq!(
        read_settings(&path).expect("read"),
        Some(settings(7, &[7, 3, 1]))
    );
    assert_eq!(
        fs::read_to_string(&path).expect("bytes"),
        r#"{"alarmAdvanceMinutes":7,"targetMinutes":[7,3,1]}"#
    );
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().expect("b")), 0o750);
    assert_eq!(mode(&root.path().join("a")), 0o750);
}

#[test]
fn update_resolves_targets_like_go_configured_policy() {
    let (_dir, path) = temp();
    let service = open(&path, &settings(9, &[]));
    for (targets, want, bytes) in [
        (
            vec![],
            vec![5, 3, 1],
            r#"{"alarmAdvanceMinutes":7,"targetMinutes":[5,3,1]}"#,
        ),
        (
            vec![9],
            vec![9, 3, 1],
            r#"{"alarmAdvanceMinutes":7,"targetMinutes":[9,3,1]}"#,
        ),
        (
            vec![1, 9, 9, 0],
            vec![9, 1],
            r#"{"alarmAdvanceMinutes":7,"targetMinutes":[9,1]}"#,
        ),
    ] {
        service.update(&settings(7, &targets)).expect("update");

        assert_eq!(service.get(), settings(7, &want), "{targets:?}");
        assert_eq!(fs::read_to_string(&path).expect("bytes"), bytes);
    }
    service
        .update(&settings(3_000_000, &[3_000_000, 3, 1]))
        .expect("large advance");
    assert_eq!(
        fs::read_to_string(&path).expect("bytes"),
        r#"{"alarmAdvanceMinutes":3000000,"targetMinutes":[3000000,3,1]}"#
    );
}

#[test]
fn non_positive_advance_is_rejected_before_any_directory_is_created() {
    let root = tempfile::tempdir().expect("tempdir");
    let path = root.path().join("a").join("settings.json");
    let service = open(&path, &settings(9, &[]));

    for advance in [0, -2] {
        let error = service
            .update(&settings(advance, &[3]))
            .expect_err("rejected");
        assert_matches!(error, Error::NonPositiveAdvance);
        assert_eq!(
            error.to_string(),
            "alarmAdvanceMinutes must be greater than 0"
        );
    }
    assert!(!root.path().join("a").exists());
    assert_eq!(service.get(), settings(9, &[5, 3, 1]));
}

#[test]
fn update_drops_unknown_stored_fields() {
    let (dir, path) = temp();
    fs::write(
        &path,
        r#"{"alarmAdvanceMinutes":5,"unknownToggle":true,"targetMinutes":[5,1]}"#,
    )
    .expect("seed");
    let service = open(&path, &settings(5, &[]));

    service.update(&settings(7, &[7])).expect("update");

    let raw = fs::read_to_string(dir.path().join("settings.json")).expect("bytes");
    assert!(!raw.contains("unknownToggle"), "{raw}");
}

#[test]
fn explicit_target_minutes_survive_reload_without_rewrite() {
    let (_dir, path) = temp();
    let service = open(&path, &settings(30, &[30, 15, 5, 1]));
    service.update(&service.get()).expect("update");

    assert_eq!(
        open(&path, &settings(5, &[])).get().target_minutes,
        [30, 15, 5, 1]
    );

    let original = r#"{"alarmAdvanceMinutes":5,"targetMinutes":[5,1]}"#;
    fs::write(&path, original).expect("seed");
    let reloaded = open(&path, &settings(9, &[9, 5, 1]));

    assert_eq!(reloaded.get().target_minutes, [5, 1]);
    assert_eq!(fs::read_to_string(&path).expect("bytes"), original);
}

#[test]
fn update_leaves_no_temp_file_behind() {
    let (dir, path) = temp();
    let service = open(&path, &settings(5, &[]));

    service.update(&settings(7, &[])).expect("update");

    let names: Vec<String> = fs::read_dir(dir.path())
        .expect("list")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, ["settings.json"]);
    assert_eq!(
        open(&path, &settings(5, &[])).get().alarm_advance_minutes,
        7
    );
}

#[test]
fn failed_update_on_a_read_only_directory_keeps_file_and_published_settings() {
    let (dir, path) = temp();
    let service = open(&path, &settings(5, &[]));
    let previous = settings(9, &[9, 5, 1]);
    service.update(&previous).expect("seed");
    let before = fs::read(&path).expect("before");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).expect("chmod");
    if fs::write(dir.path().join("probe"), "x").is_ok() {
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("restore");
        return;
    }

    let failed = service.update(&settings(11, &[11, 3, 1]));
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("restore");

    assert_matches!(failed, Err(Error::CreateTemp(_)), "{failed:?}");
    assert_eq!(service.get(), previous);
    assert_eq!(fs::read(&path).expect("after"), before);
    assert_eq!(open(&path, &settings(5, &[])).get(), previous);
}

#[test]
fn unsupported_or_unreadable_stored_files_fail_construction() {
    let (dir, path) = temp();
    fs::write(&path, r#"{"alarmAdvanceMinutes":1}"#).expect("seed");

    let unsupported = Service::with_defaults(path, &settings(5, &[]));
    let blocked = dir.path().join("file");
    fs::write(&blocked, "x").expect("file");
    let not_a_directory = Service::with_defaults(blocked.join("settings.json"), &settings(5, &[]));

    assert_matches!(unsupported, Err(Error::Read(_)));
    assert_matches!(not_a_directory, Err(Error::Read(_)));
}

#[test]
fn build_derives_defaults_from_configured_targets() {
    let (_dir, path) = temp();
    for (configured, want) in [
        (vec![7], settings(7, &[7, 3, 1])),
        (vec![], settings(5, &[5, 3, 1])),
        (vec![1, 10, 10, 4], settings(10, &[10, 4, 1])),
    ] {
        let built = Service::build(path.clone(), &configured).expect("build");
        assert_eq!(built.get(), want, "{configured:?}");
    }
    assert_eq!(open(&path, &settings(9, &[2])).get(), settings(9, &[2, 1]));
    assert_eq!(
        open(&path, &settings(0, &[0, -1])).get(),
        settings(0, &[5, 3, 1])
    );
}
