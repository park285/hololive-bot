use super::super::errors::failure;
use crate::gemini::{Cause, Error};

type BadRequest = (&'static str, &'static str, &'static str);

const GO_BAD_REQUESTS: [BadRequest; 24] = [
    (
        r#"{"error":{"status":"FAILED_PRECONDITION","details":42}}"#,
        "rejected",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (
        r#"{"error":{"details":42,"status":"FAILED_PRECONDITION"}}"#,
        "rejected",
        "decision status 400",
    ),
    (
        r#"{"error":{"code":"safety","details":42}}"#,
        "rejected",
        "decision status 400 safety",
    ),
    (
        r#"{"error":{"details":42,"code":"safety"}}"#,
        "rejected",
        "decision status 400 safety",
    ),
    (
        r#"{"error":{"code":"safety","message":7}}"#,
        "rejected",
        "decision status 400",
    ),
    (
        r#"{"error":{"message":7,"status":"FAILED_PRECONDITION"}}"#,
        "rejected",
        "decision status 400",
    ),
    (
        r#"{"error":{"status":"FAILED_PRECONDITION","message":7}}"#,
        "rejected",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (
        r#"{"error":{"details":[{"reason":"API_KEY_INVALID"}],"message":7}}"#,
        "rejected",
        "decision status 400 API_KEY_INVALID",
    ),
    (
        r#"{"error":{"details":[{"reason":7},{"reason":"API_KEY_INVALID"}]}}"#,
        "rejected",
        "decision status 400",
    ),
    (
        r#"{"error":{"details":[{"reason":"API_KEY_INVALID"},5]}}"#,
        "rejected",
        "decision status 400 API_KEY_INVALID",
    ),
    (
        r#"{"error":{"details":[5,{"reason":"API_KEY_INVALID"}]}}"#,
        "rejected",
        "decision status 400",
    ),
    ("not json", "rejected", "decision status 400"),
    (
        r#"{"error":{"status":"FAILED_PRECONDITION"}} x"#,
        "rejected",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (r#"{"error":42}"#, "rejected", "decision status 400"),
    (
        r#"{"error":{"code":"safety"},"error":{}}"#,
        "rejected",
        "decision status 400",
    ),
    (
        r#"{"error":{"status":"FAILED_PRECONDITION","status":"x"}}"#,
        "rejected",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (
        r#"{"error":{"status":"FAILED_PRECONDITION","details":null}}"#,
        "unavailable",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (
        r#"{"error":{"status":"FAILED_PRECONDITION","details":{"reason":"API_KEY_INVALID"}}}"#,
        "rejected",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (
        r#"{"error":{"code":"safety","status":5}}"#,
        "rejected",
        "decision status 400",
    ),
    (
        r#"{"error":{"status":"FAILED_PRECONDITION","code":{"a":1}}}"#,
        "unavailable",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (
        r#"{"error":{"status":"FAILED_PRECONDITION","extra":[1,2]}}"#,
        "unavailable",
        "decision status 400 FAILED_PRECONDITION",
    ),
    ("null", "rejected", "decision status 400"),
    (r#"{"error":null}"#, "rejected", "decision status 400"),
    (
        r#"{"error":{"status":"failed_precondition"}}"#,
        "rejected",
        "decision status 400",
    ),
];

#[test]
fn bad_request_bodies_keep_the_fields_go_decodes_before_an_error() {
    for (body, class, status) in GO_BAD_REQUESTS {
        let error = failure(400, body.as_bytes());
        let got = match &error {
            Error::Blocked(Some(_)) => "blocked",
            Error::Unavailable(Cause::Status(_)) => "unavailable",
            Error::Rejected(_) => "rejected",
            _ => "other",
        };
        assert_eq!(got, class, "{body}");
        assert_eq!(
            error.status().map(|s| s.to_string()).as_deref(),
            Some(status),
            "{body}"
        );
    }
}
