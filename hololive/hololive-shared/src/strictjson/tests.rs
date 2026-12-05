use serde::Deserialize;

use super::{GO_SYNTAX, decode};

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
struct Sample {
    name: String,
    items: Vec<i64>,
}

#[derive(Debug, Deserialize)]
struct Outer {
    #[serde(rename = "inner")]
    _inner: Option<Sample>,
    #[serde(rename = "list")]
    _list: Vec<Sample>,
}

#[test]
fn structs_require_objects_at_any_depth() {
    assert!(decode::<Sample>(br#"["a",[1]]"#).is_err());
    assert!(decode::<Outer>(br#"{"inner":{"name":"a"},"list":[{}]}"#).is_ok());
    assert!(decode::<Outer>(br#"{"inner":["a",[1]],"list":[]}"#).is_err());
    assert!(decode::<Outer>(br#"{"inner":null,"list":[["a",[1]]]}"#).is_err());
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Zeroes {
    flag: bool,
    count: i32,
    ratio: f64,
    text: String,
    items: Vec<i64>,
    nested: Sample,
    maybe: Option<i64>,
}

#[test]
fn null_members_and_elements_become_go_zero_values() {
    let decoded: Zeroes = decode(
        br#"{"flag":null,"count":null,"ratio":null,"text":null,"items":[1,null],"nested":null,"maybe":null}"#,
    )
    .expect("nulls");
    let expected = Zeroes {
        items: vec![1, 0],
        ..Zeroes::default()
    };
    assert_eq!(decoded, expected);
    assert!(decode::<Zeroes>(br#"{"nested":[]}"#).is_err());
    assert!(decode::<Zeroes>(br#"{"count":"1"}"#).is_err());
    assert!(decode::<Zeroes>(br#"{"count":1.5}"#).is_err());
    assert!(decode::<Zeroes>(br#"{"count":4294967296}"#).is_err());
    assert_eq!(
        decode::<Zeroes>(br#"{"count":-0}"#)
            .expect("negative zero")
            .count,
        0
    );
}

#[test]
fn json_text_follows_go_jsontext_verdicts() {
    let accepted: [&[u8]; 3] = [
        br#"{"name":"a"}  "#,
        br#"{"Name":"x","other":{"y":[1e400]}}"#,
        br#"{"name":"a\u0000"}"#,
    ];
    let rejected: [&[u8]; 7] = [
        br#"{"name":"a","name":"b"}"#,
        br#"{"other":{"x":1,"x":2}}"#,
        br#"{"name":"a"} x"#,
        br#"{"name":"\ud800"}"#,
        b"{\"name\":\"\xff\"}",
        "\u{feff}{\"name\":\"a\"}".as_bytes(),
        br#"{"items":[1.5]}"#,
    ];
    for input in accepted {
        assert!(
            decode::<Sample>(input).is_ok(),
            "{}",
            String::from_utf8_lossy(input)
        );
    }
    for input in rejected {
        assert!(
            decode::<Sample>(input).is_err(),
            "{}",
            String::from_utf8_lossy(input)
        );
    }
}

fn nested(depth: usize) -> String {
    format!(
        "{}{}0{}{}",
        "{\"a\":[".repeat(depth / 2),
        "[".repeat(depth % 2),
        "]".repeat(depth % 2),
        "]}".repeat(depth / 2)
    )
}

#[test]
fn go_syntax_allows_128_levels_and_numbers_without_a_range_limit() {
    assert_eq!(GO_SYNTAX.validate(&nested(128)), Ok(()));
    assert!(GO_SYNTAX.validate(&nested(129)).is_err());
    for accepted in ["1e400", "-1e400", &"9".repeat(400), "-0.5e-3", "1E+2"] {
        assert_eq!(GO_SYNTAX.validate(accepted), Ok(()), "{accepted}");
    }
    for rejected in ["01", "1.", ".5", "1e", "+1", "NaN", "Infinity"] {
        assert!(GO_SYNTAX.validate(rejected).is_err(), "{rejected}");
    }
}
