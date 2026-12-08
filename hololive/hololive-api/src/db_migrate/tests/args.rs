use std::time::Duration;

use crate::db_migrate::{ArgsError, Invocation, parse};
use crate::migration_runner::Mode;
use hololive_process::goflag::parse_duration as parse_go_duration;

fn argv(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

fn invoke(args: &[&str]) -> Result<Invocation, ArgsError> {
    parse(&argv(args), false)
}

#[test]
fn single_flags_select_one_mode() {
    let cases = [
        (&[][..], Mode::Migrate),
        (&["--schema-only"][..], Mode::SchemaOnly),
        (&["-check"][..], Mode::Check),
        (&["--configure-login-roles"][..], Mode::ConfigureLoginRoles),
        (&["--initialize=true"][..], Mode::Initialize),
        (&["--check=false", "--initialize"][..], Mode::Initialize),
    ];
    for (args, mode) in cases {
        assert_eq!(
            invoke(args).map(|invocation| invocation.mode),
            Ok(mode),
            "{args:?}"
        );
    }
}

#[test]
fn conflicting_or_stray_arguments_are_rejected() {
    let cases = [
        (&["--check", "--initialize"][..], ArgsError::MultipleModes),
        (&["--schema-only", "extra"][..], ArgsError::Positional),
        (&["--", "extra"][..], ArgsError::Positional),
        (&["-"][..], ArgsError::Positional),
        (&["--nope"][..], ArgsError::UnknownFlag("nope".to_owned())),
        (
            &["---check"][..],
            ArgsError::BadSyntax("---check".to_owned()),
        ),
        (
            &["--statement-timeout"][..],
            ArgsError::MissingValue("statement-timeout".to_owned()),
        ),
        (&["-h"][..], ArgsError::Help),
    ];
    for (args, error) in cases {
        assert_eq!(invoke(args), Err(error), "{args:?}");
    }
    assert_eq!(
        invoke(&["--"]).map(|invocation| invocation.mode),
        Ok(Mode::Migrate)
    );
}

#[test]
fn deployment_builds_accept_exactly_one_deploy_mode() {
    for mode in ["--schema-only", "--initialize", "--check"] {
        assert!(parse(&argv(&[mode]), true).is_ok(), "{mode}");
    }
    for args in [
        &[][..],
        &["--configure-login-roles"][..],
        &["--check", "--check"][..],
        &["-check"][..],
    ] {
        assert_eq!(
            parse(&argv(args), true),
            Err(ArgsError::DeploymentOnly),
            "{args:?}"
        );
    }
    assert_eq!(
        ArgsError::DeploymentOnly.to_string(),
        "specify --schema-only, --check, or --initialize"
    );
}

#[test]
fn statement_timeouts_follow_go_durations() {
    let accepted = [
        ("0", Duration::ZERO),
        ("-0", Duration::ZERO),
        ("90s", Duration::from_secs(90)),
        ("1.5m", Duration::from_secs(90)),
        ("1m30s", Duration::from_secs(90)),
        (".5s", Duration::from_millis(500)),
        ("10m0s", Duration::from_mins(10)),
        ("250ms", Duration::from_millis(250)),
    ];
    for (text, expected) in accepted {
        let invocation = invoke(&["--statement-timeout", text]).expect(text);
        assert_eq!(invocation.statement_timeout, expected, "{text}");
    }
}

#[test]
fn statement_timeouts_outside_go_durations_or_bounds_are_rejected() {
    for text in ["10m1s", "-1s", "11m"] {
        assert_eq!(
            invoke(&["--statement-timeout", text]),
            Err(ArgsError::StatementTimeout),
            "{text}"
        );
    }
    for text in ["", "5", "1x", "s", "1.s5", "+-1s"] {
        assert!(
            matches!(
                invoke(&["--statement-timeout", text]),
                Err(ArgsError::BadValue { .. })
            ),
            "{text}"
        );
    }
    assert_eq!(
        parse_go_duration("1h"),
        Some((false, Duration::from_hours(1)))
    );
    assert_eq!(parse_go_duration("3000000h"), None);
}

#[test]
fn messages_name_the_rejected_flag() {
    assert_eq!(
        ArgsError::MultipleModes.to_string(),
        "select a single migration or login-role operation"
    );
    assert_eq!(
        ArgsError::Positional.to_string(),
        "unexpected positional argument"
    );
    assert_eq!(
        ArgsError::StatementTimeout.to_string(),
        "statement-timeout must be between 0 and 10m0s"
    );
    assert_eq!(
        ArgsError::BadValue {
            flag: "check".to_owned(),
            value: "maybe".to_owned()
        }
        .to_string(),
        "invalid boolean value \"maybe\" for -check: parse error"
    );
}
