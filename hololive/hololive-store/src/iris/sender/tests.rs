use iris_client::{Client, ReplyAcceptedResponse};

use super::{Outcome, Prepared, Route, SendError, Sender, admitted_request_id};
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
        assert_eq!(route.as_str().parse::<Route>(), Ok(route));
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

#[test]
fn admission_requires_a_queued_success_with_a_request_id() {
    let accepted = |success, delivery: &str, request_id: &str| {
        let mut response = ReplyAcceptedResponse::default();
        response.success = success;
        response.delivery = delivery.to_owned();
        response.request_id = request_id.to_owned();
        response
    };
    assert_eq!(
        admitted_request_id(&accepted(true, " Queued ", " reply-1 ")).ok(),
        Some("reply-1".to_owned())
    );
    for rejected in [
        accepted(false, "queued", "reply-1"),
        accepted(true, "sent", "reply-1"),
        accepted(true, "queued", "  "),
    ] {
        let error = admitted_request_id(&rejected).expect_err("rejected admission");
        assert_eq!(error.outcome(), Outcome::OutcomeUnknown, "{rejected:?}");
        assert!(!error.reissuable());
    }
}

#[tokio::test]
async fn accepted_replies_return_the_trimmed_request_id() {
    for route in [Route::Text, Route::RichText] {
        let client = serve(Script::Json(200, ACCEPTED)).await;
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
        (Script::Json(409, MISMATCH), Outcome::Failed, false),
        (
            Script::Json(500, r#"{"message":"boom"}"#),
            Outcome::Failed,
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
    let sender = Sender::<Client>::new(serve(Script::Json(200, ACCEPTED)).await, None);
    let prepared = sender
        .prepare("kakao:group-1", "**plain**", "**rich**")
        .await;
    assert_eq!(prepared.route, Route::Text);
    let error = sender
        .send("kakao:group-1", &prepared, "hololive-alarm:abc")
        .await
        .expect_err("no kakao sender configured");
    assert!(matches!(
        error,
        SendError::Kakao(hololive_shared::kakaobot::SendError::Unconfigured)
    ));
    assert_eq!(error.outcome(), Outcome::Failed);
    assert!(!error.reissuable());
}
