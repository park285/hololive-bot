use super::{Targets, persisted_target_minutes};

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
