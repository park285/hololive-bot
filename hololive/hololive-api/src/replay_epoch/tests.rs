use std::assert_matches;
use std::future;

use envutil::Env;

use super::{Options, ParseError, parse_options, run};

#[test]
fn parse_options_requires_explicit_attribution() {
    let cases = [
        vec![],
        vec!["--reason=bounded replay".to_owned()],
        vec!["--activated-by=operator".to_owned()],
        vec![
            "--activated-by= operator".to_owned(),
            "--reason=bounded replay".to_owned(),
        ],
        vec![
            "--activated-by=operator".to_owned(),
            "--reason=bounded".to_owned(),
            "extra".to_owned(),
        ],
    ];
    for args in cases {
        assert!(parse_options(&args).is_err(), "args={args:?}");
    }
}

#[test]
fn parse_options_preserves_audit_fields() {
    let args = [
        "--activated-by=operator-a".to_owned(),
        "--reason=establish bounded historical replay".to_owned(),
    ];
    let parsed = parse_options(&args).expect("parse audit options");
    assert_eq!(
        parsed,
        Options {
            activated_by: "operator-a".to_owned(),
            reason: "establish bounded historical replay".to_owned(),
        }
    );

    let split_args = [
        "--activated-by".to_owned(),
        "operator-b".to_owned(),
        "--reason".to_owned(),
        "manual replay".to_owned(),
    ];
    let parsed_split = parse_options(&split_args).expect("parse split audit options");
    assert_eq!(parsed_split.activated_by, "operator-b");
    assert_eq!(parsed_split.reason, "manual replay");
}

#[test]
fn parse_options_rejects_oversized_fields() {
    let oversized_reason = [
        "--activated-by=operator-a".to_owned(),
        format!("--reason={}", "x".repeat(1025)),
    ];
    assert_matches!(
        parse_options(&oversized_reason),
        Err(ParseError::InvalidFlag(_))
    );

    let oversized_operator = [
        format!("--activated-by={}", "o".repeat(129)),
        "--reason=valid reason".to_owned(),
    ];
    assert_matches!(
        parse_options(&oversized_operator),
        Err(ParseError::InvalidFlag(_))
    );
}

#[tokio::test]
async fn help_and_validation_and_config_error_exit_codes() {
    let mut out = Vec::new();
    let code = run(
        &["--help".to_owned()],
        &Env::default(),
        future::pending(),
        &mut out,
    )
    .await;
    assert_eq!(code, 0);
    assert!(String::from_utf8_lossy(&out).contains("--activated-by"));

    let mut invalid_err = Vec::new();
    let code = run(&[], &Env::default(), future::pending(), &mut invalid_err).await;
    assert_eq!(code, 2);

    let mut cfg_err = Vec::new();
    let args = [
        "--activated-by=operator-a".to_owned(),
        "--reason=bounded replay".to_owned(),
    ];
    let code = run(&args, &Env::default(), future::pending(), &mut cfg_err).await;
    assert_eq!(code, 1);
    let parsed: serde_json::Value = serde_json::from_slice(&cfg_err).expect("json error output");
    assert_eq!(parsed["level"], "ERROR");
}
