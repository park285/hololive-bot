use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use envutil::Env;
use hololive_admin::config::AdminPlaneConfig;
use hololive_api_shared::alarmhttp::InternalH3Options;
use hololive_shared::settings::{PostgresSettings, ServerSettings};
use hololive_youtube::runtime::config::RetentionAges;

use super::listeners::validate_listener_ports;
use super::load::{load_admin_plane_section, load_bot_plane_runtime, load_runtime_config};
use super::validate::{
    validate_admin_plane, validate_alarm_provider_url, validate_plane_pool,
    validate_youtube_plane_database_role,
};
use super::worker_profile::{
    API_WORKER_IDENTITY, ApiWorkerProfile, WORKER_BOT_REPLY_OUTBOX, WORKER_BOT_WEBHOOK_INBOX,
    WORKER_SOURCE_OBSERVATION, load_api_worker_profile,
};
use super::youtube::{
    apply_source_observation_worker_profile, load_youtube_plane_config,
    validate_youtube_production_retention,
};
use super::{BotPlaneConfig, RuntimeConfig};

fn profile_fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src/config/testdata/stack-worker-profile-api.json")
}

fn write_mutated_profile(
    dir: &tempfile::TempDir,
    mutate: impl FnOnce(&mut serde_json::Value),
) -> PathBuf {
    let raw = fs::read_to_string(profile_fixture_path()).expect("read fixture");
    let mut doc: serde_json::Value = serde_json::from_str(&raw).expect("parse fixture");
    mutate(&mut doc);
    let path = dir.path().join("profile.json");
    fs::write(&path, serde_json::to_vec(&doc).expect("encode fixture")).expect("write fixture");
    path
}

fn base_dev_env(profile_path: &str) -> Vec<(&'static str, &str)> {
    vec![
        ("APP_ENV", "development"),
        ("SERVER_PORT", "30001"),
        ("HOLOLIVE_H3_ADDR", ":30001"),
        ("HOLOLIVE_H3_CERT_FILE", "/tmp/cert.pem"),
        ("HOLOLIVE_H3_KEY_FILE", "/tmp/key.pem"),
        ("IRIS_BASE_URL", "https://iris.example.invalid"),
        ("IRIS_H3_CA_CERT_FILE", "/tmp/iris-ca.pem"),
        ("IRIS_BOT_TOKEN", "bot-token"),
        ("IRIS_WEBHOOK_TOKEN", "webhook-token"),
        ("KAKAO_ROOMS", "room-1"),
        ("HOLODEX_API_KEY", "holodex-key"),
        ("ALARM_INTERNAL_URL", "https://127.0.0.1:30007"),
        ("HOLOLIVE_INTERNAL_H3_CA_CERT_FILE", "/tmp/internal-ca.pem"),
        ("HOLOLIVE_INTERNAL_H3_SERVER_NAME", "alarm.internal"),
        ("POSTGRES_USER", "hololive_runtime"),
        ("STACK_WORKER_PROFILE_FILE", profile_path),
    ]
}

fn listener_test_runtime(short_link_addr: &str) -> RuntimeConfig {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = profile_fixture_path().to_string_lossy().into_owned();
    let pairs = base_dev_env(&path);
    let env = Env::from_pairs(pairs);
    let mut cfg = load_runtime_config(&env).expect("load base runtime");
    drop(dir);
    cfg.bot.server = ServerSettings {
        port: 30001,
        h3_addr: ":30001".to_owned(),
        short_link_addr: short_link_addr.to_owned(),
        metrics_addr: ":30091".to_owned(),
        ..cfg.bot.server
    };
    cfg.admin.server = ServerSettings {
        port: 30006,
        h3_addr: ":30006".to_owned(),
        ..cfg.admin.server
    };
    cfg
}

#[test]
fn load_runtime_and_bot_plane_ignore_durable_store_path_and_generic_pools() {
    let profile_path = profile_fixture_path().to_string_lossy().into_owned();
    let mut pairs = base_dev_env(&profile_path);
    pairs.extend([
        ("BOT_DURABLE_STORE_PATH", "relative/bad.sqlite"),
        ("POSTGRES_POOL_MIN_CONNS", "ignored"),
        ("POSTGRES_POOL_MAX_CONNS", "ignored"),
        ("BOT_POSTGRES_POOL_MIN_CONNS", "0"),
    ]);
    let env = Env::from_pairs(pairs);
    let bot: BotPlaneConfig = load_bot_plane_runtime(&env).expect("bot plane ignores durable path");
    assert_eq!(bot.postgres.pool_min_conns, 0);
    let rt = load_runtime_config(&env).expect("runtime ignores generic pool keys");
    assert_eq!(rt.bot.postgres.pool_min_conns, 0);
    assert_eq!(rt.bot.postgres.pool_max_conns, 4);
    assert_eq!(rt.admin.postgres.pool_max_conns, 4);
    assert_eq!(rt.admin.server.metrics_addr, "");
}

#[test]
fn kakao_image_base_url_must_be_an_https_origin_served_by_the_short_link_listener() {
    let profile_path = profile_fixture_path().to_string_lossy().into_owned();
    let load = |base_url: &'static str, short_link_addr: &'static str| {
        let mut pairs = base_dev_env(&profile_path);
        pairs.extend([
            ("KAKAO_BOT_IMAGE_BASE_URL", base_url),
            ("HOLOLIVE_SHORT_LINK_ADDR", short_link_addr),
        ]);
        load_bot_plane_runtime(&Env::from_pairs(pairs))
            .map(|bot| bot.kakao_bot_image_base_url)
            .map_err(|error| hololive_shared::failure::render(&error))
    };
    for accepted in [
        "",
        "https://short.holoshi.com",
        "https://short.holoshi.com/",
    ] {
        assert_eq!(load(accepted, ":30101").as_deref(), Ok(accepted));
    }
    for rejected in [
        "http://short.holoshi.com",
        "https://short.holoshi.com/i",
        "https://short.holoshi.com?x=1",
        "https://user@short.holoshi.com",
        "https://",
    ] {
        let error = load(rejected, ":30101").expect_err(rejected);
        assert!(
            error.contains("must be an https origin"),
            "{rejected}: {error}"
        );
    }
    let error = load("https://short.holoshi.com", "").expect_err("needs listener");
    assert!(
        error.contains("requires HOLOLIVE_SHORT_LINK_ADDR"),
        "{error}"
    );
}

#[test]
fn load_runtime_config_rejects_pprof_listener_before_bind() {
    let profile_path = profile_fixture_path().to_string_lossy().into_owned();
    let mut pairs = base_dev_env(&profile_path);
    pairs.push(("HOLOLIVE_PPROF_ADDR", ":30061"));
    let err = load_runtime_config(&Env::from_pairs(pairs)).expect_err("pprof listener rejected");
    let rendered = hololive_shared::failure::render(&err);
    assert!(
        rendered.contains("HOLOLIVE_PPROF_ADDR is not supported by the Rust runtime; unset it"),
        "{rendered}"
    );
}

#[test]
fn internal_h3_options_do_not_fall_back_to_server_h3_env() {
    let profile_path = profile_fixture_path().to_string_lossy().into_owned();
    let mut pairs = base_dev_env(&profile_path);
    pairs.extend([
        ("HOLOLIVE_H3_CA_CERT_FILE", "/should/not/be-used.crt"),
        ("HOLOLIVE_H3_SERVER_NAME", "should.not.be.used"),
    ]);
    pairs.retain(|(key, _)| *key != "HOLOLIVE_INTERNAL_H3_SERVER_NAME");
    pairs.push(("HOLOLIVE_INTERNAL_H3_SERVER_NAME", " alarm.internal "));
    let env = Env::from_pairs(pairs);
    let rt = load_runtime_config(&env).expect("load runtime");
    assert_eq!(rt.bot.internal_h3.ca_cert_file, "/tmp/internal-ca.pem");
    assert_eq!(rt.bot.internal_h3.server_name, "alarm.internal");
    assert_eq!(rt.admin.internal_h3.ca_cert_file, "/tmp/internal-ca.pem");
    assert_eq!(rt.admin.internal_h3.server_name, "alarm.internal");
}

#[test]
fn admin_plane_loads_without_bot_or_collector_env() {
    let env = Env::from_pairs([
        ("APP_ENV", "development"),
        ("SERVER_PORT", "30006"),
        ("HOLOLIVE_H3_ADDR", ":30006"),
        ("HOLOLIVE_H3_CERT_FILE", "/tmp/cert.pem"),
        ("HOLOLIVE_H3_KEY_FILE", "/tmp/key.pem"),
    ]);
    let admin: AdminPlaneConfig =
        load_admin_plane_section(&env).expect("admin plane loads independently");
    validate_admin_plane(&admin, &env).expect("admin plane validates independently");
    assert!(admin.ingestion.photo_sync_enabled);
}

#[test]
fn configure_planes_invalid_int_names_offending_env_key() {
    let profile_path = profile_fixture_path().to_string_lossy().into_owned();
    for key in [
        "HOLOLIVE_ADMIN_API_PORT",
        "ADMIN_API_POSTGRES_POOL_MIN_CONNS",
        "ADMIN_API_POSTGRES_POOL_MAX_CONNS",
        "BOT_POSTGRES_POOL_MIN_CONNS",
        "BOT_POSTGRES_POOL_MAX_CONNS",
    ] {
        let mut pairs = base_dev_env(&profile_path);
        pairs.push((key, "1.5"));
        let env = Env::from_pairs(pairs);
        let err = load_runtime_config(&env).expect_err("invalid plane int");
        let rendered = hololive_shared::failure::render(&err);
        assert!(rendered.contains("configure hololive-api planes"));
        assert!(rendered.contains(key));
    }
}

#[test]
fn alarm_provider_url_validation_matches_the_runtime_client() {
    let trusted = InternalH3Options {
        ca_cert_file: "/tmp/internal-ca.pem".to_owned(),
        server_name: "alarm.internal".to_owned(),
    };
    validate_alarm_provider_url("https://alarm:30007", &trusted).expect("https origin");
    for raw in [
        "",
        "https:///alarm",
        "http://127.0.0.1:30007",
        "grpc://alarm:30007",
        "https://user:pass@alarm:30007",
        "https://alarm:30007/v1",
        "https://alarm:30007?q=1",
    ] {
        assert!(validate_alarm_provider_url(raw, &trusted).is_err(), "{raw}");
    }
    for missing in [
        InternalH3Options {
            ca_cert_file: String::new(),
            ..trusted.clone()
        },
        InternalH3Options {
            server_name: String::new(),
            ..trusted
        },
    ] {
        assert!(validate_alarm_provider_url("https://alarm:30007", &missing).is_err());
    }
}

#[test]
fn production_accepts_a_postgres_socket_without_tls() {
    let profile_path = profile_fixture_path().to_string_lossy().into_owned();
    let mut pairs = base_dev_env(&profile_path);
    pairs.retain(|(key, _)| *key != "APP_ENV");
    pairs.extend([
        ("APP_ENV", "production"),
        ("API_SECRET_KEY", "0123456789abcdef0123456789abcdef"),
        ("POSTGRES_SOCKET_PATH", "/run/postgresql"),
        ("POSTGRES_SSLMODE", "disable"),
    ]);
    let env = Env::from_pairs(pairs);
    let loaded = load_runtime_config(&env);
    let rendered = loaded
        .as_ref()
        .err()
        .map_or_default(|error| hololive_shared::failure::render(error));
    assert!(!rendered.contains("ssl mode"), "{rendered}");
}

type ProfileCase = (&'static str, fn(&mut serde_json::Value));

#[test]
fn observation_shutdown_allows_two_ten_second_transactions_and_the_drain() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_mutated_profile(&dir, |doc| {
        doc["workers"][WORKER_SOURCE_OBSERVATION]["executor"]["attempt_timeout"]["milliseconds"] =
            serde_json::json!(10_000);
    });
    let env = Env::from_pairs([(
        "STACK_WORKER_PROFILE_FILE",
        path.to_string_lossy().into_owned(),
    )]);
    load_api_worker_profile(&env).expect("the exact shutdown boundary fits");
}

#[test]
fn api_worker_profile_rejects_settings_the_runtime_cannot_use() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cases: [ProfileCase; 4] = [
        ("source observation shutdown drain", |doc| {
            doc["workers"][WORKER_SOURCE_OBSERVATION]["executor"]["attempt_timeout"]["milliseconds"] =
                serde_json::json!(10_001);
        }),
        ("inbox max_attempts", |doc| {
            doc["workers"][WORKER_BOT_WEBHOOK_INBOX]["settings"]["max_attempts"] =
                serde_json::json!(i64::from(u32::MAX) + 1);
        }),
        ("outbox max_attempts", |doc| {
            doc["workers"][WORKER_BOT_REPLY_OUTBOX]["settings"]["max_attempts"] =
                serde_json::json!(i64::from(u32::MAX) + 1);
        }),
        ("retention order", |doc| {
            let terminal =
                doc["workers"][WORKER_BOT_WEBHOOK_INBOX]["settings"]["terminal_retention_ms"]
                    .as_i64()
                    .expect("terminal retention");
            doc["workers"][WORKER_BOT_REPLY_OUTBOX]["settings"]["manual_review_retention_ms"] =
                serde_json::json!(terminal - 1);
        }),
    ];
    for (name, mutate) in cases {
        let path = write_mutated_profile(&dir, mutate);
        let env = Env::from_pairs([(
            "STACK_WORKER_PROFILE_FILE",
            path.to_string_lossy().into_owned(),
        )]);
        assert!(load_api_worker_profile(&env).is_err(), "{name}");
    }
}

#[test]
fn listener_port_validation_cases() {
    validate_listener_ports(&listener_test_runtime(":30101")).expect("distinct ports");
    validate_listener_ports(&listener_test_runtime(":30001")).expect("tcp vs udp allowed");
    let mut distinct_hosts = listener_test_runtime("127.0.0.1:30091");
    distinct_hosts.bot.server.metrics_addr = "100.100.1.3:30091".to_owned();
    validate_listener_ports(&distinct_hosts).expect("distinct hosts allowed");
    assert!(validate_listener_ports(&listener_test_runtime(":30091")).is_err());
    assert!(validate_listener_ports(&listener_test_runtime("not-an-addr")).is_err());
    let mut bad_admin = listener_test_runtime(":30101");
    bad_admin.admin.server.h3_addr = ":30004".to_owned();
    assert!(validate_listener_ports(&bad_admin).is_err());
}

#[test]
fn plane_pool_and_database_role_and_sum_validation() {
    let base_pg = PostgresSettings::endpoint_from_env(&Env::default()).expect("default postgres");
    let ok = PostgresSettings {
        pool_min_conns: 1,
        pool_max_conns: 4,
        ..base_pg.clone()
    };
    validate_plane_pool("bot", &ok).expect("bot ok");
    validate_plane_pool("admin", &ok).expect("admin ok");
    let bot_one = PostgresSettings {
        pool_min_conns: 0,
        pool_max_conns: 1,
        ..base_pg
    };
    assert!(validate_plane_pool("bot", &bot_one).is_err());
    validate_plane_pool("admin", &bot_one).expect("admin 1 max ok");
    validate_youtube_plane_database_role("hololive_runtime").expect("runtime user");
    assert!(validate_youtube_plane_database_role("postgres_admin").is_err());

    let mut over_budget = listener_test_runtime(":30101");
    over_budget.bot.postgres.pool_max_conns = 10;
    over_budget.admin.postgres.pool_max_conns = 4;
    over_budget.youtube.pool.max_conns = 4;
    let env = Env::default();
    assert!(over_budget.validate(&env).is_err());
}

#[test]
fn api_worker_profile_fixture_and_boundary_checks() {
    let path = profile_fixture_path().to_string_lossy().into_owned();
    assert_eq!(API_WORKER_IDENTITY.worker_ids.len(), 3);
    let env = Env::from_pairs([("STACK_WORKER_PROFILE_FILE", path.as_str())]);
    let profile: ApiWorkerProfile = load_api_worker_profile(&env).expect("fixture valid");

    let mut yt = load_youtube_plane_config(&Env::default()).expect("youtube defaults");
    apply_source_observation_worker_profile(&mut yt, &profile);
    yt.validate().expect("youtube default with profile valid");
    assert_eq!(yt.retention.ages, RetentionAges::default());
    assert_eq!(yt.graces.live_unresolvable, Duration::from_mins(10));

    let dir = tempfile::tempdir().expect("tempdir");
    let bad_ret = write_mutated_profile(&dir, |doc| {
        doc["workers"][WORKER_BOT_WEBHOOK_INBOX]["settings"]["terminal_retention_ms"] =
            serde_json::json!(604_800_000);
        doc["workers"][WORKER_BOT_WEBHOOK_INBOX]["executor"]["enabled"] = serde_json::json!(false);
    });
    let bad_env = Env::from_pairs([(
        "STACK_WORKER_PROFILE_FILE",
        bad_ret.to_string_lossy().into_owned(),
    )]);
    assert!(load_api_worker_profile(&bad_env).is_err());

    let bad_outbox = write_mutated_profile(&dir, |doc| {
        doc["workers"][WORKER_BOT_REPLY_OUTBOX]["executor"]["attempt_timeout"]["milliseconds"] =
            serde_json::json!(120_000);
    });
    let outbox_env = Env::from_pairs([(
        "STACK_WORKER_PROFILE_FILE",
        bad_outbox.to_string_lossy().into_owned(),
    )]);
    assert!(load_api_worker_profile(&outbox_env).is_err());
}

#[test]
fn api_worker_profile_rejects_an_automatic_replay_horizon_past_iris_dedup() {
    let dir = tempfile::tempdir().expect("tempdir");
    let horizon = i64::try_from(iris_client::REPLY_AUTOMATIC_REPLAY_HORIZON.as_millis())
        .expect("horizon fits");
    for (value, valid) in [(horizon, true), (horizon + 1, false)] {
        let path = write_mutated_profile(&dir, |doc| {
            doc["workers"][WORKER_BOT_REPLY_OUTBOX]["settings"]["automatic_replay_horizon_ms"] =
                serde_json::json!(value);
        });
        let env = Env::from_pairs([(
            "STACK_WORKER_PROFILE_FILE",
            path.to_string_lossy().into_owned(),
        )]);
        match load_api_worker_profile(&env) {
            Ok(_) => assert!(valid, "{value}"),
            Err(error) => {
                assert!(!valid, "{value}: {error}");
                assert!(
                    error.to_string().contains("automatic replay horizon"),
                    "{error}"
                );
            }
        }
    }
}

#[test]
fn youtube_plane_retention_variables_set_their_own_age() {
    let env = Env::from_pairs([
        ("YOUTUBE_PLANE_RETENTION_QUEUE_PROCESSED_DAYS", "101"),
        ("YOUTUBE_PLANE_RETENTION_QUEUE_DLQ_DAYS", "102"),
        ("YOUTUBE_PLANE_RETENTION_COLLISION_DAYS", "103"),
        ("YOUTUBE_PLANE_RETENTION_LIVE_ABSENCE_SLOTS_DAYS", "104"),
        ("YOUTUBE_PLANE_RETENTION_CONTENT_ABSENCE_SLOTS_DAYS", "105"),
        ("YOUTUBE_PLANE_RETENTION_CHECKPOINT_HISTORY_DAYS", "106"),
        ("YOUTUBE_PLANE_RETENTION_PROJECTION_RETIRED_DAYS", "107"),
        ("YOUTUBE_PLANE_RETENTION_COMMUNITY_PAGE_DAYS", "108"),
        ("YOUTUBE_PLANE_RETENTION_VIDEO_LIST_DAYS", "109"),
        ("YOUTUBE_PLANE_RETENTION_SHORTS_LIST_DAYS", "110"),
        ("YOUTUBE_PLANE_RETENTION_LIVE_SNAPSHOT_DAYS", "111"),
        ("YOUTUBE_PLANE_RETENTION_CHANNEL_PROFILE_DAYS", "112"),
        ("YOUTUBE_PLANE_RETENTION_CHANNEL_PHOTO_DAYS", "113"),
        ("YOUTUBE_PLANE_RETENTION_SCHEDULE_SNAPSHOT_DAYS", "114"),
        ("YOUTUBE_PLANE_RETENTION_CHANNEL_LIVE_CHECK_DAYS", "115"),
        ("YOUTUBE_PLANE_RETENTION_VIDEO_LIVE_CHECK_DAYS", "116"),
        ("YOUTUBE_PLANE_RETENTION_REPEAT_OBSERVATION_DAYS", "117"),
    ]);
    let days = |count: u64| Duration::from_hours(24 * count);

    let loaded = load_youtube_plane_config(&env).expect("retention overrides");

    assert_eq!(
        loaded.retention.ages,
        RetentionAges {
            queue_processed: days(101),
            queue_dlq: days(102),
            collision: days(103),
            live_absence_slots: days(104),
            content_absence_slots: days(105),
            checkpoint_history: days(106),
            projection_retired: days(107),
            community_page: days(108),
            video_list: days(109),
            shorts_list: days(110),
            live_snapshot: days(111),
            channel_profile: days(112),
            channel_photo: days(113),
            schedule_snapshot: days(114),
            channel_live_check: days(115),
            video_live_check: days(116),
            repeat_observation: days(117),
        }
    );
}

#[test]
fn youtube_plane_negative_and_production_retention_validation() {
    let neg_env = Env::from_pairs([("YOUTUBE_PLANE_RETENTION_QUEUE_PROCESSED_DAYS", "-1")]);
    assert!(load_youtube_plane_config(&neg_env).is_err());

    let zero_env = Env::from_pairs([("YOUTUBE_PLANE_RETENTION_QUEUE_PROCESSED_DAYS", "0")]);
    let mut zero_cfg = load_youtube_plane_config(&zero_env).expect("zero allowed in dev");
    validate_youtube_production_retention("development", &zero_cfg).expect("dev allows zero");
    assert!(validate_youtube_production_retention("production", &zero_cfg).is_err());
    zero_cfg.enabled = false;
    validate_youtube_production_retention("production", &zero_cfg)
        .expect("disabled skips zero retention");
}
