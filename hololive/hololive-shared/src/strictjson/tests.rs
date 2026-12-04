use serde::Deserialize;

use super::decode;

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
