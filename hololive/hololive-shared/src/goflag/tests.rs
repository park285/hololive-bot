use std::time::Duration;

use crate::goflag::{FlagError, Kind, parse, parse_duration, parse_int};

const SPECS: [(&str, Kind); 2] = [("on", Kind::Bool), ("value", Kind::Value)];

type Parsed = (Vec<(&'static str, Option<String>)>, Vec<String>);

fn run(args: &[&str]) -> Result<Parsed, FlagError> {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let mut seen = Vec::new();
    let rest = parse(&SPECS, &args, |name, value| {
        seen.push((name, value.map(str::to_owned)));
        Ok::<(), FlagError>(())
    })?;
    Ok((seen, rest.to_vec()))
}

#[test]
fn flags_follow_the_go_flag_package() {
    assert_eq!(
        run(&["-on", "--value", "x", "-value=y", "rest", "-on"]),
        Ok((
            vec![
                ("on", None),
                ("value", Some("x".to_owned())),
                ("value", Some("y".to_owned()))
            ],
            vec!["rest".to_owned(), "-on".to_owned()]
        ))
    );
    assert_eq!(
        run(&["-on=false", "--", "-on"]),
        Ok((
            vec![("on", Some("false".to_owned()))],
            vec!["-on".to_owned()]
        ))
    );
}

#[test]
fn malformed_and_unknown_flags_fail_like_go() {
    assert_eq!(run(&["-"]), Ok((Vec::new(), vec!["-".to_owned()])));
    assert_eq!(
        run(&["---on"]),
        Err(FlagError::BadSyntax("---on".to_owned()))
    );
    assert_eq!(run(&["-=on"]), Err(FlagError::BadSyntax("-=on".to_owned())));
    assert_eq!(run(&["-help"]), Err(FlagError::Help));
    assert_eq!(run(&["-x"]), Err(FlagError::UnknownFlag("x".to_owned())));
    assert_eq!(
        run(&["-value"]),
        Err(FlagError::MissingValue("value".to_owned()))
    );
}

#[test]
fn integers_accept_go_base_prefixes() {
    for (text, value) in [
        ("3", 3),
        ("+3", 3),
        ("-3", -3),
        ("03", 3),
        ("0x1F", 31),
        ("0b11", 3),
        ("0o7", 7),
        ("0", 0),
        ("0_3", 3),
        ("0X_3", 3),
        ("1_000", 1000),
        ("-0b1_1", -3),
    ] {
        assert_eq!(parse_int(text), Some(value), "{text}");
    }
    for text in [
        "",
        "-",
        "0x",
        "3.0",
        "abc",
        "9223372036854775808",
        "--3",
        "+-3",
        "3_",
        "_3",
        "0_x3",
        "1__0",
        "0x_",
    ] {
        assert_eq!(parse_int(text), None, "{text}");
    }
    assert_eq!(parse_int("-9223372036854775808"), Some(i64::MIN));
}

#[test]
fn durations_follow_go_time_parse_duration() {
    assert_eq!(
        parse_duration("1m30s"),
        Some((false, Duration::from_secs(90)))
    );
    assert_eq!(
        parse_duration("-1.5h"),
        Some((true, Duration::from_mins(90)))
    );
    assert_eq!(parse_duration("0"), Some((false, Duration::ZERO)));
    assert_eq!(parse_duration("1"), None);
    assert_eq!(parse_duration("2562048h"), None);
}
