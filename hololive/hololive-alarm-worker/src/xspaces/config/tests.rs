use std::fs;
use std::path::Path;

use super::{Config, ConfigError, Target};

fn channel(fill: char) -> String {
    format!("UC{}", fill.to_string().repeat(22))
}

fn target(user_id: &str, channel_id: &str) -> Target {
    Target {
        user_id: user_id.to_owned(),
        channel_id: channel_id.to_owned(),
    }
}

fn config(targets: Vec<Target>, poll_seconds: u64) -> Config {
    Config {
        targets,
        poll_seconds,
    }
}

fn load(dir: &Path, raw: &str) -> Result<Config, ConfigError> {
    let path = dir.join("xspaces.json");
    fs::write(&path, raw).expect("write config");
    Config::load(&path)
}

#[test]
fn a_config_file_loads_with_the_default_interval() {
    let dir = tempfile::tempdir().expect("tempdir");
    let raw = format!(
        r#"{{"targets":[{{"user_id":"123","channel_id":"{}"}}]}}"#,
        channel('a')
    );
    let loaded = load(dir.path(), &raw).expect("load");
    assert_eq!(loaded, config(vec![target("123", &channel('a'))], 120));
}

#[test]
fn config_files_reject_unknown_members_and_oversized_input() {
    let dir = tempfile::tempdir().expect("tempdir");
    let nested = format!(
        r#"{{"targets":[{{"user_id":"123","channel_id":"{}","name":"x"}}]}}"#,
        channel('a')
    );
    assert!(matches!(
        load(dir.path(), &nested),
        Err(ConfigError::Json(_))
    ));
    let top = format!(
        r#"{{"targets":[{{"user_id":"123","channel_id":"{}"}}],"extra":1}}"#,
        channel('a')
    );
    assert!(matches!(load(dir.path(), &top), Err(ConfigError::Json(_))));
    let padded = format!("{}{}", " ".repeat(65_537), r#"{"targets":[]}"#);
    assert!(matches!(
        load(dir.path(), &padded),
        Err(ConfigError::TooLarge)
    ));
}

fn valid() -> Target {
    target("123", &channel('a'))
}

#[test]
fn target_count_and_interval_are_bounded() {
    assert!(config(vec![valid()], 120).validate().is_ok());
    assert!(config(vec![valid()], 3600).validate().is_ok());
    for (targets, poll_seconds) in [
        (vec![], 120),
        (vec![valid()], 119),
        (vec![valid()], 3601),
        (std::iter::repeat_with(valid).take(101).collect(), 120),
    ] {
        assert!(matches!(
            config(targets, poll_seconds).validate(),
            Err(ConfigError::Bounds)
        ));
    }
}

#[test]
fn targets_must_be_valid_and_distinct() {
    for targets in [
        vec![valid(), valid()],
        vec![valid(), target("124", &channel('a'))],
        vec![valid(), target("123", &channel('b'))],
        vec![target("12a", &channel('a'))],
        vec![target(&"1".repeat(21), &channel('a'))],
        vec![target("123", &format!("UX{}", "a".repeat(22)))],
        vec![target("123", &format!("UC{}", "a".repeat(21)))],
        vec![target("123", &format!("UC{}.", "a".repeat(21)))],
    ] {
        assert!(matches!(
            config(targets, 120).validate(),
            Err(ConfigError::Target)
        ));
    }
}
