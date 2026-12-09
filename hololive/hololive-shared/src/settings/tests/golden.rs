use std::time::Duration;

use envutil::Env;
use hololive_process::duration;

use crate::runtimepolicy::{
    self, NOTIFICATION_EGRESS_ROLE_ENV, NOTIFICATION_EGRESS_ROLE_OFF, SslModeError,
};
use crate::secret::Secret;
use crate::settings::{
    EnvError, LoadError, ServerSettings, Strict, required_millis, required_positive_int,
    required_seconds, validate_server_transports,
};

const KEY: &str = "CFGREC_VALUE";

const INVALID_INT_INPUTS: [&str; 6] = [
    "abc",
    "5_0",
    "0x10",
    "1e3",
    "9223372036854775808",
    "-9223372036854775809",
];

fn value_env(value: Option<&str>) -> Env {
    Env::from_pairs(value.map(|value| (KEY, value)))
}

fn finish_strict<T>(
    value: Option<&str>,
    read: impl FnOnce(&mut Strict<'_>) -> T,
) -> Result<T, LoadError> {
    let env = value_env(value);
    let mut strict = Strict::new(&env);
    let parsed = read(&mut strict);
    strict.finish("settings").map(|()| parsed)
}

fn assert_single_error(error: &LoadError, check: impl FnOnce(&EnvError) -> bool, label: &str) {
    let items: Vec<&EnvError> = error.errors.iter().collect();
    assert_eq!(items.len(), 1, "{label}: {items:?}");
    assert!(check(items[0]), "{label}: {items:?}");
}

fn load_server(vars: &[(&str, &str)]) -> Result<ServerSettings, LoadError> {
    ServerSettings::from_env(
        &Env::from_pairs(vars.iter().copied()),
        Secret::new("fixture-key"),
    )
}

#[test]
fn required_positive_int_validates_defaults_syntax_and_bounds() {
    for (raw, want) in [
        (None, 7_i64),
        (Some("5"), 5),
        (Some("+5"), 5),
        (Some("007"), 7),
        (Some(" 12 "), 12),
        (Some("9223372036"), 9_223_372_036),
        (Some("9223372037"), 9_223_372_037),
        (Some("9223372036854"), 9_223_372_036_854),
        (Some("9223372036855"), 9_223_372_036_855),
        (Some("9223372036854775807"), i64::MAX),
    ] {
        assert_eq!(
            required_positive_int(&value_env(raw), KEY, 7).expect("valid"),
            want,
            "{raw:?}"
        );
    }

    for raw in [
        "",
        " ",
        "0",
        "-1",
        "-9223372036",
        "-9223372037",
        "-9223372036854",
        "-9223372036855",
    ]
    .into_iter()
    .chain(INVALID_INT_INPUTS)
    {
        assert!(
            required_positive_int(&value_env(Some(raw)), KEY, 7).is_err(),
            "{raw:?}"
        );
    }
}

#[test]
fn required_seconds_validates_defaults_syntax_and_bounds() {
    for (raw, secs) in [
        (None, 2_u64),
        (Some("5"), 5),
        (Some("+5"), 5),
        (Some("007"), 7),
        (Some(" 12 "), 12),
        (Some("9223372036"), 9_223_372_036),
    ] {
        assert_eq!(
            required_seconds(&value_env(raw), KEY, Duration::from_secs(2)).expect("seconds"),
            Duration::from_secs(secs),
            "{raw:?}"
        );
    }

    for raw in [
        "",
        " ",
        "0",
        "-1",
        "9223372037",
        "-9223372036",
        "-9223372037",
        "9223372036854",
        "9223372036855",
        "-9223372036854",
        "-9223372036855",
        "9223372036854775807",
    ]
    .into_iter()
    .chain(INVALID_INT_INPUTS)
    {
        assert!(
            required_seconds(&value_env(Some(raw)), KEY, Duration::from_secs(2)).is_err(),
            "{raw:?}"
        );
    }
}

#[test]
fn required_millis_validates_defaults_syntax_and_bounds() {
    for (raw, millis) in [
        (None, 1_500_u64),
        (Some("5"), 5),
        (Some("+5"), 5),
        (Some("007"), 7),
        (Some(" 12 "), 12),
        (Some("9223372036"), 9_223_372_036),
        (Some("9223372037"), 9_223_372_037),
        (Some("9223372036854"), 9_223_372_036_854),
    ] {
        assert_eq!(
            required_millis(&value_env(raw), KEY, Duration::from_millis(1_500)).expect("millis"),
            Duration::from_millis(millis),
            "{raw:?}"
        );
    }

    for raw in [
        "",
        " ",
        "0",
        "-1",
        "-9223372036",
        "-9223372037",
        "9223372036855",
        "-9223372036854",
        "-9223372036855",
        "9223372036854775807",
    ]
    .into_iter()
    .chain(INVALID_INT_INPUTS)
    {
        assert!(
            required_millis(&value_env(Some(raw)), KEY, Duration::from_millis(1_500)).is_err(),
            "{raw:?}"
        );
    }
}

#[test]
fn strict_int_preserves_defaults_and_reports_parse_errors() {
    for (raw, want) in [
        (None, 3_i64),
        (Some(""), 3),
        (Some(" "), 3),
        (Some("0"), 0),
        (Some("-1"), -1),
        (Some("5"), 5),
        (Some("+5"), 5),
        (Some("007"), 7),
        (Some(" 12 "), 12),
        (Some("9223372036"), 9_223_372_036),
        (Some("9223372037"), 9_223_372_037),
        (Some("-9223372036"), -9_223_372_036),
        (Some("-9223372037"), -9_223_372_037),
        (Some("9223372036854"), 9_223_372_036_854),
        (Some("9223372036855"), 9_223_372_036_855),
        (Some("-9223372036854"), -9_223_372_036_854),
        (Some("-9223372036855"), -9_223_372_036_855),
        (Some("9223372036854775807"), i64::MAX),
    ] {
        assert_eq!(
            finish_strict(raw, |strict| strict.int(KEY, 3)).expect("int"),
            want,
            "{raw:?}"
        );
    }

    for raw in INVALID_INT_INPUTS {
        let error = finish_strict(Some(raw), |strict| strict.int(KEY, 3)).expect_err(raw);
        assert_single_error(
            &error,
            |item| matches!(item, EnvError::Int { key, .. } if key == KEY),
            raw,
        );
    }
}

#[test]
fn strict_seconds_preserves_defaults_and_valid_values() {
    for (raw, want_secs) in [
        (None, 90_i64),
        (Some(""), 90),
        (Some(" "), 90),
        (Some("0"), 0),
        (Some("-1"), -1),
        (Some("5"), 5),
        (Some("+5"), 5),
        (Some("007"), 7),
        (Some(" 12 "), 12),
        (Some("9223372036"), 9_223_372_036),
        (Some("-9223372036"), -9_223_372_036),
    ] {
        assert_eq!(
            finish_strict(raw, |strict| {
                strict.seconds(KEY, time::Duration::seconds(90))
            })
            .expect("seconds"),
            time::Duration::seconds(want_secs),
            "{raw:?}"
        );
    }
}

#[test]
fn strict_seconds_reports_parse_and_range_errors() {
    for raw in INVALID_INT_INPUTS {
        let error = finish_strict(Some(raw), |strict| {
            strict.seconds(KEY, time::Duration::seconds(90))
        })
        .expect_err(raw);
        assert_single_error(
            &error,
            |item| matches!(item, EnvError::Duration { key, .. } if key == KEY),
            raw,
        );
    }
    for raw in [
        "9223372037",
        "-9223372037",
        "9223372036854",
        "9223372036855",
        "-9223372036854",
        "-9223372036855",
        "9223372036854775807",
    ] {
        let error = finish_strict(Some(raw), |strict| {
            strict.seconds(KEY, time::Duration::seconds(90))
        })
        .expect_err(raw);
        assert_single_error(
            &error,
            |item| matches!(item, EnvError::DurationRange(key) if key == KEY),
            raw,
        );
    }
}

#[test]
fn strict_millis_preserves_defaults_and_valid_values() {
    for (raw, want_millis) in [
        (None, 1_500_i64),
        (Some(""), 1_500),
        (Some(" "), 1_500),
        (Some("0"), 0),
        (Some("-1"), -1),
        (Some("5"), 5),
        (Some("+5"), 5),
        (Some("007"), 7),
        (Some(" 12 "), 12),
        (Some("9223372036"), 9_223_372_036),
        (Some("9223372037"), 9_223_372_037),
        (Some("-9223372036"), -9_223_372_036),
        (Some("-9223372037"), -9_223_372_037),
        (Some("9223372036854"), 9_223_372_036_854),
        (Some("-9223372036854"), -9_223_372_036_854),
    ] {
        assert_eq!(
            finish_strict(raw, |strict| {
                strict.millis(KEY, time::Duration::milliseconds(1_500))
            })
            .expect("millis"),
            time::Duration::milliseconds(want_millis),
            "{raw:?}"
        );
    }
}

#[test]
fn strict_millis_reports_parse_and_range_errors() {
    for raw in INVALID_INT_INPUTS {
        let error = finish_strict(Some(raw), |strict| {
            strict.millis(KEY, time::Duration::milliseconds(1_500))
        })
        .expect_err(raw);
        assert_single_error(
            &error,
            |item| matches!(item, EnvError::Duration { key, .. } if key == KEY),
            raw,
        );
    }
    for raw in ["9223372036855", "-9223372036855", "9223372036854775807"] {
        let error = finish_strict(Some(raw), |strict| {
            strict.millis(KEY, time::Duration::milliseconds(1_500))
        })
        .expect_err(raw);
        assert_single_error(
            &error,
            |item| matches!(item, EnvError::DurationRange(key) if key == KEY),
            raw,
        );
    }
}

#[test]
fn server_settings_defaults_and_parse_errors() {
    let defaults = load_server(&[]).expect("defaults");
    assert_eq!(
        defaults,
        ServerSettings {
            port: 30_001,
            api_key: Secret::new("fixture-key"),
            http_transports: vec!["h3".to_owned()],
            h3_addr: ":30001".to_owned(),
            h3_cert_file: String::new(),
            h3_key_file: String::new(),
            short_link_addr: String::new(),
            metrics_addr: String::new(),
        }
    );
    assert!(validate_server_transports(&defaults).is_err());

    for bad_port in [
        &[("SERVER_PORT", "abc")][..],
        &[("HOLOLIVE_HTTP_TRANSPORTS", "grpc"), ("SERVER_PORT", "abc")][..],
    ] {
        let error = load_server(bad_port).expect_err("bad port");
        assert_single_error(
            &error,
            |item| matches!(item, EnvError::Int { key, .. } if key == "SERVER_PORT"),
            "SERVER_PORT",
        );
    }

    let pprof = load_server(&[("HOLOLIVE_PPROF_ADDR", "127.0.0.1:6060")]).expect_err("pprof");
    assert_single_error(
        &pprof,
        |item| matches!(item, EnvError::Unsupported(key) if key == "HOLOLIVE_PPROF_ADDR"),
        "HOLOLIVE_PPROF_ADDR",
    );
}

#[test]
fn server_settings_trim_addresses_and_accept_h3_aliases() {
    let custom = load_server(&[
        ("HOLOLIVE_H3_CERT_FILE", " /c.pem "),
        ("HOLOLIVE_H3_KEY_FILE", "/k.pem"),
        ("SERVER_PORT", "4000"),
    ])
    .expect("custom");
    assert_eq!(
        (
            custom.port,
            custom.h3_addr.as_str(),
            custom.h3_cert_file.as_str(),
            custom.h3_key_file.as_str(),
        ),
        (4000, ":4000", "/c.pem", "/k.pem")
    );
    assert!(validate_server_transports(&custom).is_ok());

    let trimmed = load_server(&[
        ("HOLOLIVE_METRICS_ADDR", " :9100 "),
        ("HOLOLIVE_SHORT_LINK_ADDR", " :8080"),
    ])
    .expect("trimmed");
    assert_eq!(
        (
            trimmed.metrics_addr.as_str(),
            trimmed.short_link_addr.as_str()
        ),
        (":9100", ":8080")
    );
    assert!(validate_server_transports(&trimmed).is_err());
}

type EnvPairs<'a> = &'a [(&'a str, &'a str)];

#[test]
fn server_settings_validate_transport_lists() {
    let valid_cases: &[EnvPairs<'_>] = &[
        &[
            ("HOLOLIVE_H3_CERT_FILE", "/c"),
            ("HOLOLIVE_H3_KEY_FILE", "/k"),
            ("HOLOLIVE_HTTP_TRANSPORTS", " QUIC , "),
        ],
        &[
            ("HOLOLIVE_H3_ADDR", " "),
            ("HOLOLIVE_H3_CERT_FILE", "/c"),
            ("HOLOLIVE_H3_KEY_FILE", "/k"),
            ("HOLOLIVE_HTTP_TRANSPORTS", "HTTP/3"),
        ],
    ];
    for vars in valid_cases {
        let server = load_server(vars).expect("load");
        assert!(validate_server_transports(&server).is_ok(), "{vars:?}");
    }

    let invalid_cases: &[EnvPairs<'_>] = &[
        &[
            ("HOLOLIVE_H3_CERT_FILE", "/c"),
            ("HOLOLIVE_H3_KEY_FILE", "/k"),
            ("HOLOLIVE_HTTP_TRANSPORTS", "h3,grpc"),
        ],
        &[
            ("HOLOLIVE_H3_CERT_FILE", "/c"),
            ("HOLOLIVE_HTTP_TRANSPORTS", ","),
        ],
        &[
            ("HOLOLIVE_H3_ADDR", "127.0.0.1:1"),
            ("HOLOLIVE_H3_CERT_FILE", "/c"),
            ("HOLOLIVE_HTTP_TRANSPORTS", "http3"),
        ],
    ];
    for vars in invalid_cases {
        let server = load_server(vars).expect("load");
        assert!(validate_server_transports(&server).is_err(), "{vars:?}");
    }
}

#[test]
fn runtime_policy_validates_notification_roles() {
    let roles = [
        "", "off", "OFF", "owner", "Owner", "producer", "worker", "sideways", " off",
    ];
    for egress in roles {
        let require_ok = matches!(egress, "off" | "OFF");
        assert_eq!(
            runtimepolicy::require_notification_role_env(
                "collector",
                NOTIFICATION_EGRESS_ROLE_ENV,
                egress,
                &[NOTIFICATION_EGRESS_ROLE_OFF],
            )
            .is_ok(),
            require_ok,
            "{egress:?}"
        );
        for scheduler in roles {
            let allowed = matches!(egress, "" | "off" | "OFF" | "producer")
                && matches!(scheduler, "" | "off" | "OFF");
            assert_eq!(
                runtimepolicy::validate_no_notification_egress_ownership(
                    "collector",
                    egress,
                    scheduler,
                )
                .is_ok(),
                allowed,
                "egress={egress:?} scheduler={scheduler:?}"
            );
        }
    }
}

fn assert_ssl_modes_for_env(env: &str, prod: bool) {
    let insecure = |mode: &str| {
        if prod {
            Err(SslModeError::Insecure(mode.to_owned()))
        } else {
            Ok(())
        }
    };
    let cases = [
        ("", Err(SslModeError::Required)),
        (" ", Err(SslModeError::Required)),
        ("bogus", Err(SslModeError::Invalid("bogus".to_owned()))),
        ("disable", insecure("disable")),
        ("allow", insecure("allow")),
        ("prefer", insecure("prefer")),
        ("require", insecure("require")),
        ("verify-ca", insecure("verify-ca")),
        ("verify-full", Ok(())),
        (" Verify-Full ", Ok(())),
    ];
    for (mode, want) in cases {
        assert_eq!(
            runtimepolicy::validate_postgres_ssl_mode(env, mode, ""),
            want,
            "{env:?} {mode:?}"
        );
    }
}

#[test]
fn runtime_policy_validates_postgres_ssl_modes() {
    for (env, prod) in [
        ("", false),
        ("development", false),
        ("production", true),
        (" PRODUCTION ", true),
    ] {
        assert_ssl_modes_for_env(env, prod);
    }
}

#[test]
fn runtime_policy_validates_official_schedule_urls_and_holodex_key() {
    for valid in [
        "https://schedule.hololive.tv",
        " https://schedule.example/ ",
        "HTTPS://Schedule.Example",
        "https://schedule.example:8443",
    ] {
        assert!(
            runtimepolicy::validate_official_schedule_base_url(valid).is_ok(),
            "{valid}"
        );
    }
    for invalid in [
        "http://schedule.example",
        "",
        "schedule.example",
        "https:schedule.example",
        "https://",
        "https:///path",
        "https://user@schedule.example",
        "https://user:pw@schedule.example",
        "https://schedule.example/api",
        "https://schedule.example//",
        "https://schedule.example?mode=x",
        "https://schedule.example/#frag",
        "https://schedule.example/api?x=1",
        "ftp://schedule.example",
    ] {
        assert!(
            runtimepolicy::validate_official_schedule_base_url(invalid).is_err(),
            "{invalid}"
        );
    }

    assert!(runtimepolicy::validate_holodex_api_key("").is_err());
    assert!(runtimepolicy::validate_holodex_api_key(" ").is_err());
    assert!(runtimepolicy::validate_holodex_api_key("fixture").is_ok());
}

#[test]
fn process_durations_keep_the_expected_wire_format() {
    for (nanos, text) in [
        (0_u64, "0s"),
        (1, "1ns"),
        (999, "999ns"),
        (1_000, "1µs"),
        (1_500, "1.5µs"),
        (999_999, "999.999µs"),
        (1_000_000, "1ms"),
        (1_250_000, "1.25ms"),
        (100_000_000, "100ms"),
        (999_999_999, "999.999999ms"),
        (1_000_000_000, "1s"),
        (1_500_000_000, "1.5s"),
        (59_999_999_999, "59.999999999s"),
        (60_000_000_000, "1m0s"),
        (61_000_000_001, "1m1.000000001s"),
        (600_000_000_000, "10m0s"),
        (3_599_999_999_999, "59m59.999999999s"),
        (3_600_000_000_000, "1h0m0s"),
        (3_661_000_000_000, "1h1m1s"),
        (90_061_000_000_001, "25h1m1.000000001s"),
        (9_223_372_036_854_775_807, "2562047h47m16.854775807s"),
    ] {
        assert_eq!(
            duration::format(Duration::from_nanos(nanos)),
            text,
            "{nanos}"
        );
    }
}
