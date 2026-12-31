use iris_client::Client;
use std::assert_matches;

use super::{Outcome, Prepared, Route, SendError, Sender};
use crate::iris::testiris::{ACCEPTED, Script, serve, unreachable};

const OUTCOME_UNKNOWN: &str = r#"{"message":"x","code":"CLIENT_REQUEST_ID_OUTCOME_UNKNOWN"}"#;
const PRE_HANDOFF: &str = r#"{"message":"x","code":"CLIENT_REQUEST_ID_FAILED"}"#;
const MISMATCH: &str = r#"{"message":"x","code":"CLIENT_REQUEST_ID_PAYLOAD_MISMATCH"}"#;
const NOT_SUCCESS: &str = r#"{"success":false,"delivery":"queued","requestId":"reply-1"}"#;

async fn send_through(client: Client, route: Route) -> Result<String, SendError> {
    Sender::<Client>::new(client, None)
        .send(
            "room-a",
            &Prepared {
                route,
                body: "hello".to_owned(),
            },
            "hololive-alarm:abc",
        )
        .await
}

#[test]
fn routes_round_trip_through_their_stored_names() {
    for route in [Route::Text, Route::RichText] {
        assert_eq!(route.into_str().parse::<Route>(), Ok(route));
    }
    assert!("image".parse::<Route>().is_err());
    assert!("Text".parse::<Route>().is_err());
}

#[test]
fn markdown_rooms_get_the_rich_variant_verbatim() {
    assert_eq!(
        Prepared::new(true, "plain", "**rich** _body_"),
        Prepared {
            route: Route::RichText,
            body: "**rich** _body_".to_owned(),
        }
    );
    assert_eq!(Prepared::new(false, "plain", "**rich**").route, Route::Text);
}

#[tokio::test]
async fn queued_receipts_require_the_requested_type_and_exact_http_status() {
    let rich = r#"{"success":true,"delivery":"queued","requestId":"reply-123","room":"room-a","type":"richtext"}"#;
    for (route, response) in [(Route::Text, ACCEPTED), (Route::RichText, rich)] {
        let client = serve(Script::Json(202, response)).await;
        assert_eq!(
            send_through(client, route).await.ok(),
            Some("reply-123".to_owned())
        );
    }
}

#[tokio::test]
async fn send_failures_classify_like_the_dispatch_ledger_expects() {
    let cases = [
        (
            Script::Json(409, OUTCOME_UNKNOWN),
            Outcome::OutcomeUnknown,
            false,
        ),
        (Script::Json(409, PRE_HANDOFF), Outcome::Failed, true),
        (Script::Json(409, "{}"), Outcome::OutcomeUnknown, false),
        (Script::Json(200, ACCEPTED), Outcome::OutcomeUnknown, false),
        (
            Script::Json(202, NOT_SUCCESS),
            Outcome::OutcomeUnknown,
            false,
        ),
        (Script::Json(202, "{"), Outcome::OutcomeUnknown, false),
        (
            Script::Json(
                202,
                r#"{"success":true,"delivery":"queued","requestId":"r","room":"room-b","type":"text"}"#,
            ),
            Outcome::OutcomeUnknown,
            false,
        ),
        (
            Script::Json(
                202,
                r#"{"success":true,"delivery":"queued","requestId":"r","room":"room-a","type":"richtext"}"#,
            ),
            Outcome::OutcomeUnknown,
            false,
        ),
        (Script::Json(409, MISMATCH), Outcome::Failed, false),
        (
            Script::Json(500, r#"{"message":"boom"}"#),
            Outcome::OutcomeUnknown,
            false,
        ),
        (
            Script::Json(200, NOT_SUCCESS),
            Outcome::OutcomeUnknown,
            false,
        ),
        (Script::Abort, Outcome::TransportAmbiguous, false),
    ];
    for (script, outcome, reissuable) in cases {
        let error = send_through(serve(script).await, Route::Text)
            .await
            .expect_err("scripted failure");
        assert_eq!(error.outcome(), outcome, "{script:?}: {error}");
        assert_eq!(error.reissuable(), reissuable, "{script:?}: {error}");
    }
}

#[tokio::test]
async fn unreachable_iris_is_known_unsent() {
    let error = send_through(unreachable().await, Route::RichText)
        .await
        .expect_err("nothing listens");
    assert_eq!(error.outcome(), Outcome::Failed, "{error}");
    let mut root = std::error::Error::source(&error).expect("iris error");
    while let Some(cause) = root.source() {
        root = cause;
    }
    assert!(error.to_string().ends_with(&root.to_string()), "{error}");
}

#[tokio::test]
async fn official_rooms_never_reach_iris() {
    let sender = Sender::<Client>::new(serve(Script::Json(202, ACCEPTED)).await, None);
    let prepared = sender
        .prepare("kakao:group-1", "**plain**", "**rich**")
        .await;
    assert_eq!(prepared.route, Route::Text);
    let error = sender
        .send("kakao:group-1", &prepared, "hololive-alarm:abc")
        .await
        .expect_err("no kakao sender configured");
    assert_matches!(
        error,
        SendError::Kakao(crate::kakaosender::SendError::Unconfigured)
    );
    assert_eq!(error.outcome(), Outcome::Failed);
    assert!(!error.reissuable());
}
