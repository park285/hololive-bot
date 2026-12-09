use serde_json::{Value, json};

use crate::gemini::{Content, Input, Question, Request, Resolution};

fn encoded(request: &Request) -> String {
    String::from_utf8(request.encode().expect("encode")).expect("utf-8")
}

fn encoded_json(request: &Request) -> Value {
    serde_json::from_slice(&request.encode().expect("encode")).expect("json")
}

#[test]
fn contents_and_choice_questions_encode_expected_payload() {
    let request = Request::new(Input::Contents(vec![
        Content::Text("hello".to_owned()),
        Content::Image {
            mime: "image/jpeg".to_owned(),
            data: vec![0xff, 0xd8],
            resolution: Some(Resolution::Medium),
        },
    ]))
    .question("kind", Question::choice("Which?", [("b", "B"), ("a", "A")]));
    assert_eq!(
        encoded_json(&request),
        json!({
            "model": "gemini-decision-1",
            "input": [
                {"type": "text", "text": "hello"},
                {
                    "type": "image",
                    "mime_type": "image/jpeg",
                    "data": "/9g=",
                    "resolution": "medium",
                },
            ],
            "questions": {
                "kind": {
                    "type": "choice",
                    "instructions": "Which?",
                    "criteria": {"a": "A", "b": "B"},
                },
            },
        })
    );
}

#[test]
fn text_input_and_noul_questions_encode_expected_payload() {
    let request = Request::new(Input::Text("post\t\"q\" <&> \u{2028} é".to_owned()))
        .question("schedule", Question::noul("Schedule?", "Yes", "No"));
    assert_eq!(
        encoded_json(&request),
        json!({
            "model": "gemini-decision-1",
            "input": "post\t\"q\" <&> \u{2028} é",
            "questions": {
                "schedule": {
                    "type": "noul",
                    "instructions": "Schedule?",
                    "criteria": {
                        "true_description": "Yes",
                        "false_description": "No",
                    },
                },
            },
        })
    );
}

#[test]
fn questions_and_choices_keep_the_given_order() {
    let request = Request::new(Input::Contents(vec![
        Content::Image {
            mime: "image/png".to_owned(),
            data: vec![1, 2, 3],
            resolution: None,
        },
        Content::Text("x".to_owned()),
    ]))
    .question("c", Question::choice("C?", [("q", "Q")]))
    .question(
        "b",
        Question::Choice {
            instructions: "B?".to_owned(),
            criteria: [("z", "Z"), ("x", "X"), ("y", "Y")]
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .to_vec(),
        },
    )
    .question("a", Question::noul("A?", "t", "f"));
    assert_eq!(
        encoded(&request),
        concat!(
            r#"{"model":"gemini-decision-1","input":[{"type":"image","mime_type":"image/png","data":"AQID"},{"type":"text","text":"x"}],"#,
            r#""questions":{"c":{"type":"choice","instructions":"C?","criteria":{"q":"Q"}},"#,
            r#""b":{"type":"choice","instructions":"B?","criteria":{"z":"Z","x":"X","y":"Y"}},"#,
            r#""a":{"type":"noul","instructions":"A?","criteria":{"true_description":"t","false_description":"f"}}}}"#
        )
    );
}

#[test]
fn a_repeated_question_name_replaces_the_earlier_question_in_place() {
    let request = Request::new(Input::Text("p".to_owned()))
        .question("a", Question::noul("1", "t", "f"))
        .question("b", Question::noul("2", "t", "f"))
        .question("a", Question::noul("3", "t", "f"));
    let body = encoded(&request);
    assert!(
        body.contains(r#""questions":{"a":{"type":"noul","instructions":"3""#),
        "{body}"
    );
    assert_eq!(body.matches(r#""a":"#).count(), 1);
}
