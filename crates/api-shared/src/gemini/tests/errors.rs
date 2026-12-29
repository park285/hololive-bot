use super::super::errors::bad_request;
use crate::gemini::{Cause, Error};

type BadRequest = (&'static str, &'static str, &'static str);

const BAD_REQUESTS: [BadRequest; 20] = [
    (
        r#"{"error":{"status":"FAILED_PRECONDITION","details":42}}"#,
        "unavailable",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (
        r#"{"error":{"details":42,"status":"FAILED_PRECONDITION"}}"#,
        "unavailable",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (
        r#"{"error":{"code":"safety","details":42}}"#,
        "blocked",
        "decision status 400 safety",
    ),
    (
        r#"{"error":{"details":42,"code":"safety"}}"#,
        "blocked",
        "decision status 400 safety",
    ),
    (
        r#"{"error":{"code":"safety","message":7}}"#,
        "blocked",
        "decision status 400 safety",
    ),
    (
        r#"{"error":{"message":7,"status":"FAILED_PRECONDITION"}}"#,
        "unavailable",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (
        r#"{"error":{"details":[{"reason":"API_KEY_INVALID"}],"message":7}}"#,
        "unavailable",
        "decision status 400 API_KEY_INVALID",
    ),
    (
        r#"{"error":{"details":[{"reason":7},{"reason":"API_KEY_INVALID"}]}}"#,
        "unavailable",
        "decision status 400 API_KEY_INVALID",
    ),
    (
        r#"{"error":{"details":[5,{"reason":"API_KEY_INVALID"}]}}"#,
        "unavailable",
        "decision status 400 API_KEY_INVALID",
    ),
    (
        r#"{"error":{"status":"FAILED_PRECONDITION","details":{"reason":"API_KEY_INVALID"}}}"#,
        "unavailable",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (
        r#"{"error":{"status":"FAILED_PRECONDITION","code":{"a":1}}}"#,
        "unavailable",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (
        r#"{"error":{"code":400,"message":"bad","status":"FAILED_PRECONDITION","details":[]}}"#,
        "unavailable",
        "decision status 400 FAILED_PRECONDITION",
    ),
    (
        r#"{"error":{"code":"safety","status":5}}"#,
        "blocked",
        "decision status 400 safety",
    ),
    ("not json", "rejected", "decision status 400"),
    (
        r#"{"error":{"status":"FAILED_PRECONDITION"}} x"#,
        "rejected",
        "decision status 400",
    ),
    (r#"{"error":42}"#, "rejected", "decision status 400"),
    ("null", "rejected", "decision status 400"),
    (r#"{"error":null}"#, "rejected", "decision status 400"),
    (
        r#"{"error":{"status":"failed_precondition"}}"#,
        "rejected",
        "decision status 400",
    ),
    (
        r#"{"error":{"message":"Unable to process input image.","code":"invalid_request"}}"#,
        "rejected",
        "decision status 400",
    ),
];

#[test]
fn a_bad_request_body_is_read_field_by_field_in_any_order() {
    for (body, class, status) in BAD_REQUESTS {
        let error = bad_request(body.as_bytes());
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
