use std::path::{Path, PathBuf};

use super::{Settings, Targets, configured_targets, persisted_target_minutes, read_settings};
use crate::failure::render;

#[test]
fn advance_minutes_keep_the_three_and_one_minute_reminders_below_the_lead() {
    let targets = [1, 2, 3, 4, 1440]
        .map(|minutes| Targets::from_advance(minutes).map(|t| t.as_slice().to_vec()));

    assert_eq!(
        targets,
        [
            Some(vec![1]),
            Some(vec![2, 1]),
            Some(vec![3, 1]),
            Some(vec![4, 3, 1]),
            Some(vec![1440, 3, 1]),
        ]
    );
    assert_eq!(Targets::default().as_slice(), &[5, 3, 1]);
}

#[test]
fn advance_minutes_outside_one_day_are_refused() {
    for minutes in [0, 1441, u16::MAX] {
        assert_eq!(Targets::from_advance(minutes), None, "{minutes}");
    }
}

#[test]
fn persisted_target_minutes_seed_the_stored_list_unchanged() {
    let dir = tempfile::tempdir().expect("settings dir");
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{"alarmAdvanceMinutes":10,"targetMinutes":[10,5,1]}"#,
    )
    .expect("settings file");

    let targets = persisted_target_minutes(&path, &[7]).expect("persisted targets");

    assert_eq!(targets.as_slice(), &[10, 5, 1]);
}

#[test]
fn missing_settings_fall_back_to_the_configured_lead() {
    let dir = tempfile::tempdir().expect("settings dir");

    let targets =
        persisted_target_minutes(&dir.path().join("settings.json"), &[7]).expect("configured");

    assert_eq!(targets.as_slice(), &[7, 3, 1]);
}

fn settings_file(dir: &tempfile::TempDir, content: &str) -> PathBuf {
    let path = dir.path().join("settings.json");
    std::fs::write(&path, content).expect("write settings");
    path
}

fn read(content: &str) -> Result<Option<Settings>, String> {
    let dir = tempfile::tempdir().expect("tempdir");
    read_settings(&settings_file(&dir, content)).map_err(|failure| render(&failure))
}

fn settings(advance: i64, targets: &[i64]) -> Settings {
    Settings {
        alarm_advance_minutes: advance,
        target_minutes: targets.to_vec(),
    }
}

#[test]
fn reading_settings_ignores_unknown_stored_fields() {
    for content in [
        r#"{"alarmAdvanceMinutes":5,"unknownToggle":true,"targetMinutes":[5,1]}"#,
        "{\"alarmAdvanceMinutes\":5,\"targetMinutes\":[5,1],\"x\":{\"y\":[1,2]}}\n",
    ] {
        assert_eq!(read(content), Ok(Some(settings(5, &[5, 1]))), "{content}");
    }
}

#[test]
fn reading_settings_rejects_unsupported_files_like_go() {
    let no_advance = "settings file has no positive alarmAdvanceMinutes";
    let no_targets = "settings file has no positive targetMinutes; the alarmAdvanceMinutes-only format is unsupported";
    for (content, want) in [
        (r#"{"alarmAdvanceMinutes":1}"#, no_targets),
        (r#"{"targetMinutes":[5,1]}"#, no_advance),
        (
            r#"{"alarmAdvanceMinutes":5,"targetMinutes":[0,-1]}"#,
            no_targets,
        ),
        (
            r#"{"AlarmAdvanceMinutes":5,"targetMinutes":[5]}"#,
            no_advance,
        ),
        (
            r#"{"alarmAdvanceMinutes":5,"TargetMinutes":[5]}"#,
            no_targets,
        ),
        (
            r#"{"alarmAdvanceMinutes":null,"targetMinutes":[5]}"#,
            no_advance,
        ),
        (
            r#"{"alarmAdvanceMinutes":5,"targetMinutes":null}"#,
            no_targets,
        ),
        (
            r#"{"alarmAdvanceMinutes":-1,"targetMinutes":[5]}"#,
            no_advance,
        ),
        ("null", no_advance),
    ] {
        assert_eq!(read(content), Err(want.to_owned()), "{content}");
    }
}

#[test]
fn reading_settings_rejects_what_go_json_v2_cannot_decode() {
    for content in [
        r#"{"alarmAdvanceMinutes":"#,
        r#"{"alarmAdvanceMinutes":5.0,"targetMinutes":[5]}"#,
        r#"{"alarmAdvanceMinutes":1e1,"targetMinutes":[5]}"#,
        r#"{"alarmAdvanceMinutes":5,"alarmAdvanceMinutes":6,"targetMinutes":[5]}"#,
        r#"{"alarmAdvanceMinutes":5,"targetMinutes":[5]} {}"#,
        "\u{feff}{\"alarmAdvanceMinutes\":5,\"targetMinutes\":[5]}",
        r#"{"alarmAdvanceMinutes":"5","targetMinutes":[5]}"#,
        r#"{"alarmAdvanceMinutes":99999999999999999999,"targetMinutes":[5]}"#,
        r#"{"alarmAdvanceMinutes":5,"targetMinutes":["3"]}"#,
        r#"{"alarmAdvanceMinutes":5,"targetMinutes":{}}"#,
        "[]",
        "",
    ] {
        let failure = read(content).expect_err(content);
        assert!(
            failure.starts_with("decode settings file: "),
            "{content}: {failure}"
        );
    }
}

#[test]
fn reading_settings_normalizes_targets_without_rewriting_the_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let original = r#"{"alarmAdvanceMinutes":5,"targetMinutes":[1,5,5]}"#;
    let path = settings_file(&dir, original);

    let stored = read_settings(&path).expect("read");

    assert_eq!(stored, Some(settings(5, &[5, 1])));
    assert_eq!(std::fs::read_to_string(&path).expect("reread"), original);
    assert_eq!(
        read(r#"{"alarmAdvanceMinutes":5,"targetMinutes":[99999999999,7,7,0,-3,3]}"#),
        Ok(Some(settings(5, &[99_999_999_999, 7, 3])))
    );
    assert_eq!(
        read(r#"{"alarmAdvanceMinutes":5,"targetMinutes":[1]}"#),
        Ok(Some(settings(5, &[1])))
    );
}

#[test]
fn a_missing_settings_file_is_absent_and_a_directory_is_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");

    assert_eq!(
        read_settings(&dir.path().join("missing.json")).map_err(|failure| render(&failure)),
        Ok(None)
    );
    assert!(read_settings(Path::new(dir.path())).is_err());
}

#[test]
fn configured_targets_expand_a_single_minute_like_the_runtime_advance() {
    for (configured, want) in [
        (vec![15, 15, 5, 0], vec![15, 5]),
        (vec![5], vec![5, 3, 1]),
        (vec![], vec![5, 3, 1]),
        (vec![0, -1], vec![5, 3, 1]),
        (vec![2], vec![2, 1]),
        (vec![3], vec![3, 1]),
        (vec![1], vec![1]),
        (vec![7], vec![7, 3, 1]),
        (vec![1, 10, 10, 4], vec![10, 4, 1]),
    ] {
        assert_eq!(configured_targets(&configured), want, "{configured:?}");
    }
}

#[test]
fn settings_serialize_in_the_go_file_format() {
    assert_eq!(
        serde_json::to_string(&settings(7, &[9, 3, 1])).expect("encode"),
        r#"{"alarmAdvanceMinutes":7,"targetMinutes":[9,3,1]}"#
    );
    assert_eq!(
        serde_json::to_string(&settings(7, &[])).expect("encode"),
        r#"{"alarmAdvanceMinutes":7}"#
    );
}
