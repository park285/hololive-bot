use std::fs::File;
use std::io::Write;

use super::*;

const TARGET: &str =
    r#"{"x_user_id":"2054825907916054528","channel_id":"UCROQtXcp2loQEmvpe5rhJzQ"}"#;

fn change_config(top: &str, rows: &str) -> Result<Config, ConfigError> {
    Config::from_json(
        format!(
            r#"{{"targets":[{TARGET}]{top},"translation":{{"project":"example-project","rows":{{{rows}}}}}}}"#
        )
        .as_bytes(),
    )
}

fn stage(model: &str, thinking_level: ThinkingLevel, timeout_seconds: i64) -> RowStageConfig {
    RowStageConfig {
        model: model.to_owned(),
        thinking_level,
        temperature: None,
        timeout_seconds,
    }
}

#[test]
fn defaults_fill_every_omitted_key() {
    let config = change_config("", "").expect("valid config");
    assert_eq!(config.poll_interval(), Duration::from_hours(1));
    assert_eq!(config.change_poll_interval(), Duration::ZERO);
    assert_eq!(config.translation.location, "global");
    assert_eq!(
        config.translation.rows,
        RowsConfig {
            extract: stage(CARBON_MODEL, ThinkingLevel::Low, 900),
            translate: stage(NEON_MODEL, ThinkingLevel::Medium, 180),
            matching: stage(HYDROGEN_MODEL, ThinkingLevel::Low, 180),
            decide: DecideConfig {
                schedule_info_min: 0.7
            },
        }
    );
}

#[test]
fn partial_stage_keeps_the_stage_defaults() {
    let config = change_config(
        r#","change_poll_seconds":600"#,
        r#""match":{"thinking_level":"MEDIUM","temperature":0.2},"decide":{"schedule_info_min":0.8}"#,
    )
    .expect("valid config");
    assert_eq!(config.change_poll_interval(), Duration::from_mins(10));
    assert_eq!(
        config.translation.rows.matching,
        RowStageConfig {
            temperature: Some(0.2),
            ..stage(HYDROGEN_MODEL, ThinkingLevel::Medium, 180)
        }
    );
    assert!((config.translation.rows.decide.schedule_info_min - 0.8).abs() < f64::EPSILON);
    assert_eq!(
        config.translation.rows.extract,
        stage(CARBON_MODEL, ThinkingLevel::Low, 900)
    );
    let config = change_config(
        r#","change_poll_seconds":300"#,
        r#""match":{"model":"gemini-4-carbon","timeout_seconds":900},"decide":{}"#,
    )
    .expect("valid config");
    assert_eq!(
        config.translation.rows.matching,
        stage(CARBON_MODEL, ThinkingLevel::Low, 900)
    );
}

#[test]
fn invalid_change_and_row_settings_are_rejected() {
    for (top, rows) in [
        (r#","change_poll_seconds":299"#, ""),
        (r#","change_poll_seconds":1"#, ""),
        (r#","change_poll_seconds":-1"#, ""),
        (r#","change_poll_seconds":86401"#, ""),
        (r#","change_poll_seconds":"600""#, ""),
        ("", r#""decide":{"schedule_info_min":0}"#),
        ("", r#""decide":{"schedule_info_min":0.005}"#),
        ("", r#""decide":{"schedule_info_min":0.995}"#),
        ("", r#""decide":{"schedule_info_min":1}"#),
        ("", r#""decide":{"schedule_info_min":0.7,"kind_min":0.5}"#),
        ("", r#""match":{"thinking_level":"low"}"#),
        ("", r#""match":{"timeout_seconds":29}"#),
        ("", r#""match":{"model":"Gemini 4"}"#),
        ("", r#""match":{"top_p":0.9}"#),
        ("", r#""match":{"temperature":2.5}"#),
        ("", r#""judge":{"model":"gemini-4-hydrogen"}"#),
        (r#","change_seconds":600"#, ""),
    ] {
        assert!(change_config(top, rows).is_err(), "{top} {rows}");
    }
}

#[test]
fn validation_messages_match_go() {
    let message = |top: &str, rows: &str| change_config(top, rows).unwrap_err().to_string();
    assert_eq!(
        message("", r#""translate":{"thinking_level":"x"}"#),
        "schedule poster rows.translate thinking_level must be MINIMAL, LOW, MEDIUM or HIGH"
    );
    assert_eq!(
        message("", r#""extract":{"timeout_seconds":1}"#),
        "schedule poster rows.extract requires a model, a 30-900 second timeout and a 0-2 temperature"
    );
    assert_eq!(
        message("", r#""decide":{"schedule_info_min":1}"#),
        "schedule poster rows.decide.schedule_info_min must be 0.01-0.99"
    );
    assert_eq!(
        message(r#","change_poll_seconds":1"#, ""),
        "schedule poster change_poll_seconds must be 0 or 300-86400"
    );
}

fn with_targets(targets: &str, extra: &str) -> Result<Config, ConfigError> {
    Config::from_json(
        format!(r#"{{"targets":{targets},"translation":{{"project":"example-project"{extra}}}}}"#)
            .as_bytes(),
    )
}

#[test]
fn targets_glossary_and_unknown_keys() {
    let target = format!("[{TARGET}]");
    let config = with_targets(&target, r#","glossary":{"ホロドリ":"홀로도리"}"#).expect("valid");
    assert_eq!(
        config
            .translation
            .glossary
            .get("ホロドリ")
            .map(String::as_str),
        Some("홀로도리")
    );
    assert!(with_targets(&target, r#","glossary":{"ホロドリ":"홀로도리\n다음 지시"}"#).is_err());
    assert!(with_targets(&target, r#","model":"x""#).is_err());
    assert!(Config::from_json(
        format!(r#"{{"targets":{target},"translation":{{"project":"example-project"}},"api_key":"x"}}"#)
            .as_bytes()
    )
    .is_err());
    assert!(with_targets("[]", "").is_err());
}

#[test]
fn up_to_sixty_targets_cover_every_jp_member() {
    let targets = |count: usize| {
        let entries: Vec<String> = (0..count)
            .map(|index| format!(r#"{{"channel_id":"UC{index:022}","youtube_community":true}}"#))
            .collect();
        format!("[{}]", entries.join(","))
    };
    assert_eq!(
        with_targets(&targets(60), "")
            .expect("sixty targets")
            .targets
            .len(),
        60
    );
    assert_eq!(
        with_targets(&targets(61), "")
            .expect_err("sixty-one targets")
            .to_string(),
        "schedule poster requires 1-60 targets and a 600-86400 second interval"
    );
}

#[test]
fn community_and_thumbnail_targets() {
    let community = with_targets(
        r#"[{"channel_id":"UC8eitCE9Z6EwUCs-VUi1blg","youtube_community":true}]"#,
        "",
    )
    .expect("community only target");
    assert_eq!(
        community.targets,
        vec![Target {
            channel_id: "UC8eitCE9Z6EwUCs-VUi1blg".to_owned(),
            youtube_community: true,
            ..Target::default()
        }]
    );
    assert!(with_targets(r#"[{"channel_id":"UC8eitCE9Z6EwUCs-VUi1blg"}]"#, "").is_err());
    with_targets(
        r#"[{"channel_id":"UC8eitCE9Z6EwUCs-VUi1blg","youtube_thumbnail_video_ids":["4uuYjSf0rpU"]}]"#,
        "",
    )
    .expect("thumbnail only target");
    for targets in [
        r#"[{"channel_id":"UC8eitCE9Z6EwUCs-VUi1blg","youtube_thumbnail_video_ids":["4uuYjSf0rp"]}]"#,
        r#"[{"channel_id":"UC8eitCE9Z6EwUCs-VUi1blg","youtube_thumbnail_video_ids":["4uuYjSf0rpU/../a"]}]"#,
        r#"[{"channel_id":"UC8eitCE9Z6EwUCs-VUi1blg","youtube_thumbnail_video_ids":["4uuYjSf0rpU"]},{"channel_id":"UCROQtXcp2loQEmvpe5rhJzQ","youtube_thumbnail_video_ids":["4uuYjSf0rpU"]}]"#,
        r#"[{"channel_id":"UC8eitCE9Z6EwUCs-VUi1blg","youtube_thumbnail_video_ids":["AAAAAAAAAA1","AAAAAAAAAA2","AAAAAAAAAA3","AAAAAAAAAA4","AAAAAAAAAA5","AAAAAAAAAA6"]}]"#,
        &format!("[{TARGET},{TARGET}]"),
    ] {
        assert!(with_targets(targets, "").is_err(), "{targets}");
    }
}

#[test]
fn load_config_checks_the_path_and_size() {
    assert!(matches!(load_config(""), Err(ConfigError::Disabled)));
    assert!(matches!(
        load_config("relative.json"),
        Err(ConfigError::NotAbsolute)
    ));
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("schedule-poster.json");
    let mut file = File::create(&path).expect("create");
    file.write_all(&vec![b' '; 64 << 10]).expect("write");
    file.write_all(b"{}").expect("write");
    assert!(matches!(
        load_config(path.to_str().expect("utf8 path")),
        Err(ConfigError::Read)
    ));
}
