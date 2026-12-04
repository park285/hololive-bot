use super::{MAX_DEPTH, Node, parse, validate};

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
fn nesting_is_limited_like_the_go_contract() {
    assert_eq!(validate(&nested(MAX_DEPTH)), Ok(()));
    assert!(validate(&nested(MAX_DEPTH + 1)).is_err());
}

#[test]
fn numbers_follow_the_json_grammar_without_a_range_limit() {
    for accepted in ["1e400", "-1e400", &"9".repeat(400), "0", "-0.5e-3", "1E+2"] {
        assert_eq!(validate(accepted), Ok(()), "{accepted}");
    }
    for rejected in [
        "01", "-", "1.", ".5", "1e", "+1", "0x10", "1e+", "NaN", "Infinity",
    ] {
        assert!(validate(rejected).is_err(), "{rejected}");
    }
}

#[test]
fn documents_must_be_single_strict_values() {
    for accepted in [
        r#" {"a":[true,false,null,"\u00e9\ud83d\ude00"]} "#,
        "\"\\/\"",
        "[]",
        "{}",
    ] {
        assert_eq!(validate(accepted), Ok(()), "{accepted}");
    }
    for rejected in [
        "",
        "{} {}",
        r#"{"a":1,"a":2}"#,
        r#"{"\u0061":1,"a":2}"#,
        "[1,]",
        r#"{"a":1,}"#,
        "\"\u{1}\"",
        r#""\ud800""#,
        r#""\udc00""#,
        r#""\ud800\u0041""#,
        r#""\x""#,
        "nul",
        "[1 2]",
        "\u{b}1",
    ] {
        assert!(validate(rejected).is_err(), "{rejected:?}");
    }
}

#[test]
fn parsed_trees_keep_member_order_and_number_lexemes() {
    let tree = parse(r#"{"b":[1.50,"x\n"],"a":null}"#, |lexeme| {
        Some(lexeme.to_owned())
    });
    assert_eq!(
        tree,
        Ok(Node::Object(vec![
            (
                "b".to_owned(),
                Node::Array(vec![
                    Node::Number("1.50".to_owned()),
                    Node::String("x\n".to_owned())
                ])
            ),
            ("a".to_owned(), Node::Null),
        ]))
    );
    assert!(parse("[1]", |_| None).is_err());
}
