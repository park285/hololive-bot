use std::path::PathBuf;
use std::time::Duration;

use super::Env;
use crate::settings::{
    BotSettings, DEFAULT_MAX_RESPONSE_BODY_BYTES, HolodexSettings, NotificationSettings,
    OfficialScheduleSettings, settings_file_path,
};

#[test]
fn bot_settings_defaults() {
    let empty = Env::default();
    let defaults = BotSettings::from_env(&empty).expect("default bot settings");
    assert_eq!(defaults.prefix, "!");
    assert_eq!(defaults.self_user, "iris");
    assert_eq!(defaults.calendar_entry_cache_ttl, Duration::from_hours(24));
    assert!(defaults.see_more_fold);
    assert!(!defaults.markdown_replies);
}

#[test]
fn bot_settings_overrides() {
    let env = Env::from_pairs([
        ("BOT_PREFIX", " / "),
        ("BOT_SELF_USER", " bot "),
        ("BOT_CALENDAR_ENTRY_CACHE_TTL_SECONDS", "3600"),
        ("BOT_SEE_MORE_FOLD", "false"),
        ("BOT_MARKDOWN_REPLIES", "true"),
    ]);
    let loaded = BotSettings::from_env(&env).expect("overridden bot settings");
    assert_eq!(loaded.prefix, "/");
    assert_eq!(loaded.self_user, "bot");
    assert_eq!(loaded.calendar_entry_cache_ttl, Duration::from_secs(3600));
    assert!(!loaded.see_more_fold);
    assert!(loaded.markdown_replies);
}

#[test]
fn holodex_settings_defaults_and_overrides() {
    let empty = Env::default();
    let defaults = HolodexSettings::from_env(&empty).expect("default holodex settings");
    assert_eq!(defaults.timeout, Duration::from_secs(25));
    assert_eq!(defaults.concurrency.org_all_parallelism, 2);
    defaults.validate().expect("default holodex validates");

    let env = Env::from_pairs([
        ("HOLODEX_API_KEY", " primary-key "),
        ("HOLODEX_TIMEOUT_SECONDS", "45"),
        ("HOLODEX_MAX_RETRY_ATTEMPTS", "9"),
        ("HOLODEX_MAX_CONCURRENT_REQUESTS", "4"),
    ]);
    let loaded = HolodexSettings::from_env(&env).expect("overridden holodex");
    assert_eq!(loaded.api_key.expose(), "primary-key");
    assert_eq!(loaded.timeout, Duration::from_secs(45));
    loaded.validate().expect("overridden holodex validates");
}

#[test]
fn holodex_settings_reject_the_retired_connection_cap() {
    let env = Env::from_pairs([("HOLODEX_MAX_CONNS_PER_HOST", "50")]);
    let error = HolodexSettings::from_env(&env).expect_err("retired key");
    assert!(
        error
            .to_string()
            .contains("HOLODEX_MAX_CONNS_PER_HOST is not supported by the Rust runtime; unset it"),
        "{error}"
    );
}

#[test]
fn holodex_settings_rejects_invalid_values() {
    let bad_timeout = HolodexSettings {
        timeout: Duration::ZERO,
        ..HolodexSettings::default()
    };
    assert!(
        bad_timeout
            .validate()
            .expect_err("zero timeout")
            .to_string()
            .contains("HOLODEX_TIMEOUT_SECONDS must be positive")
    );

    let bad_retries = HolodexSettings {
        max_retry_attempts: 10,
        ..HolodexSettings::default()
    };
    assert!(
        bad_retries
            .validate()
            .expect_err("excess retries")
            .to_string()
            .contains("MaxRetryAttempts")
    );
}

#[test]
fn official_schedule_settings_defaults_and_overrides() {
    let env = Env::from_pairs([
        ("OFFICIAL_SCHEDULE_BASE_URL", "https://schedule.example"),
        ("OFFICIAL_SCHEDULE_TIMEOUT_SECONDS", "7"),
        ("OFFICIAL_SCHEDULE_PAGE_CACHE_TTL_SECONDS", "9"),
        ("MAX_RESPONSE_BODY_BYTES", "12345"),
    ]);
    let loaded = OfficialScheduleSettings::from_env(&env).expect("loaded official schedule");
    assert_eq!(loaded.base_url, "https://schedule.example");
    assert_eq!(loaded.timeout, Duration::from_secs(7));
    assert_eq!(loaded.page_cache_ttl, Duration::from_secs(9));
    assert_eq!(loaded.max_response_body_bytes, 12_345);
    loaded.validate().expect("valid official schedule");

    let defaults = OfficialScheduleSettings::default();
    assert_eq!(
        defaults.max_response_body_bytes,
        DEFAULT_MAX_RESPONSE_BODY_BYTES
    );
    defaults.validate().expect("default official schedule");
}

#[test]
fn official_schedule_settings_rejects_invalid_values() {
    let defaults = OfficialScheduleSettings::default();
    for invalid_url in [
        "http://schedule.example",
        "https://schedule.example?mode=invalid",
        "https://schedule.example/api",
    ] {
        let mut cfg = defaults.clone();
        cfg.base_url = invalid_url.to_owned();
        assert!(cfg.validate().is_err(), "{invalid_url} must fail");
    }

    let zero_timeout = OfficialScheduleSettings {
        timeout: Duration::ZERO,
        ..defaults
    };
    assert_eq!(
        zero_timeout
            .validate()
            .expect_err("zero timeout")
            .to_string(),
        "OFFICIAL_SCHEDULE_TIMEOUT_SECONDS must be positive"
    );

    let neg = Env::from_pairs([("OFFICIAL_SCHEDULE_PAGE_CACHE_TTL_SECONDS", "-1")]);
    assert!(OfficialScheduleSettings::from_env(&neg).is_err());
}

#[test]
fn notification_settings_and_settings_file_path() {
    let env = Env::from_pairs([
        ("ALARM_SHORT_LINK_BASE_URL", " https://short.holoshi.com "),
        ("NOTIFICATION_ADVANCE_MINUTES", "15, bad, 5"),
        ("CHECK_INTERVAL_SECONDS", "30"),
        ("SETTINGS_DIR", " /var/lib/hololive "),
    ]);
    let loaded = NotificationSettings::from_env(&env).expect("loaded notification");
    assert_eq!(loaded.advance_minutes, vec![15, 5]);
    assert_eq!(loaded.check_interval, Duration::from_secs(30));
    assert_eq!(
        loaded.alarm_short_link_base_url,
        "https://short.holoshi.com"
    );
    assert_eq!(
        settings_file_path(&env),
        PathBuf::from("/var/lib/hololive").join("settings.json")
    );
    assert_eq!(
        settings_file_path(&Env::default()),
        PathBuf::from("data").join("settings.json")
    );
}
