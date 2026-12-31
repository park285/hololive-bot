use std::assert_matches;
use std::convert::Infallible;
use std::net::SocketAddr;

use bytes::Bytes;
use http_body_util::Full;
use hyper::Response;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use kakaotalk_bot::{BotToken, Client};
use tokio::net::TcpListener;

use super::{Receipt, SendError, Sender, text_response};

const ROOM: &str = "kakao:group-1";
const REQUEST: &str = "hololive-alarm:abc";

async fn kakao(status: u16, body: &'static str) -> Sender {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind scripted kakao");
    let address = listener.local_addr().expect("scripted kakao address");
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let service = service_fn(move |_| {
                std::future::ready(Ok::<_, Infallible>(
                    Response::builder()
                        .status(status)
                        .header("content-type", "application/json")
                        .body(Full::new(Bytes::from_static(body.as_bytes())))
                        .expect("scripted response"),
                ))
            });
            tokio::spawn(
                hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service),
            );
        }
    });
    let token = BotToken::new("test-token").expect("token");
    Sender::from_client(
        Client::new(token)
            .expect("client")
            .with_base_url(format!("http://{address}")),
    )
}

async fn send(status: u16, body: &'static str) -> Result<String, SendError> {
    kakao(status, body).await.send(ROOM, "알림", REQUEST).await
}

#[tokio::test]
async fn delivered_and_absent_rooms_become_handoff_receipts() {
    let delivered = send(200, r#"{"totalCount":1,"sendCount":1,"errorCount":0}"#)
        .await
        .expect("delivered");
    assert_eq!(delivered, "kakao-official:delivered:hololive-alarm:abc");
    let absent = send(400, r#"{"code":-880,"msg":"bot is not in the room"}"#)
        .await
        .expect("absent room");
    assert_eq!(absent, "kakao-official:absent:hololive-alarm:abc");
}

#[tokio::test]
async fn empty_and_partial_receipts_neither_complete_nor_allow_resend() {
    for (body, sent, total) in [
        (r#"{"totalCount":0,"sendCount":0,"errorCount":0}"#, 0, 0),
        (r#"{"totalCount":2,"sendCount":1,"errorCount":1}"#, 1, 2),
    ] {
        let error = send(200, body).await.expect_err("incomplete delivery");
        assert_matches!(error, SendError::Incomplete(r) if r.sent == sent && r.total == total);
        assert!(!error.retryable() && !error.outcome_unknown() && !error.not_sent());
        assert!(!crate::iris::SendError::Kakao(error).reissuable());
    }
}

#[tokio::test]
async fn rejected_sends_keep_their_retry_class() {
    let quota = send(400, r#"{"code":-10,"msg":"quota"}"#)
        .await
        .expect_err("quota");
    assert!(quota.quota_exceeded() && quota.retryable() && !quota.outcome_unknown());

    let unauthorized = send(401, r#"{"code":-401,"msg":"auth"}"#)
        .await
        .expect_err("auth");
    assert!(unauthorized.auth_failed() && !unauthorized.retryable());

    let muted = send(400, r#"{"code":-879,"msg":"notifications off"}"#)
        .await
        .expect_err("muted");
    assert!(!muted.retryable() && !muted.auth_failed() && !muted.outcome_unknown());

    let undelivered = send(200, r#"{"totalCount":1,"sendCount":0,"errorCount":1}"#)
        .await
        .expect_err("undelivered");
    assert_matches!(undelivered, SendError::Incomplete(_));
    assert!(!undelivered.retryable() && !undelivered.outcome_unknown());
}

#[tokio::test]
async fn unreadable_replies_are_outcome_unknown_and_never_retried() {
    let error = send(200, "not json").await.expect_err("unknown");
    assert!(error.outcome_unknown());
    assert!(!error.retryable());
    let error = crate::iris::SendError::Kakao(error);
    assert_eq!(error.outcome(), crate::iris::Outcome::OutcomeUnknown);
    assert!(!error.reissuable());
}

#[tokio::test]
async fn stored_cards_are_sent_and_corrupt_cards_fail_without_retry() {
    let sender = kakao(200, r#"{"totalCount":1,"sendCount":1,"errorCount":0}"#).await;
    let card = serde_json::to_string(&text_response("카드").expect("card")).expect("json");
    let delivered = sender
        .send_card(ROOM, &card, REQUEST)
        .await
        .expect("delivered");
    assert_eq!(Receipt::parse(&delivered), Some(Receipt::Delivered));
    let corrupt = sender
        .send_card(ROOM, "{\"version\":", REQUEST)
        .await
        .expect_err("corrupt card");
    assert_matches!(corrupt, SendError::Card(_));
    assert!(!corrupt.retryable() && !corrupt.outcome_unknown() && !corrupt.not_sent());
}

#[tokio::test]
async fn unreachable_kakao_is_retryable_and_bad_rooms_never_send() {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind probe");
    let address = listener.local_addr().expect("probe address");
    drop(listener);
    let sender = Sender::from_client(
        Client::new(BotToken::new("test-token").expect("token"))
            .expect("client")
            .with_base_url(format!("http://{address}")),
    );
    let error = sender
        .send(ROOM, "알림", REQUEST)
        .await
        .expect_err("unreachable");
    assert!(error.not_sent() && error.retryable());
    assert_matches!(
        sender.send("room-a", "알림", REQUEST).await,
        Err(SendError::NotOfficialRoom)
    );
    assert_matches!(
        sender.send("kakao: ", "알림", REQUEST).await,
        Err(SendError::InvalidRoom(_))
    );
}

#[test]
fn empty_tokens_leave_the_sender_unconfigured() {
    assert!(Sender::connect("  ").expect("empty token").is_none());
    assert!(Sender::connect("token").expect("token").is_some());
}

#[test]
fn long_text_is_split_into_at_most_three_bubbles() {
    let line = "가".repeat(99);
    let text = vec![line; 40].join("\n");
    let response = text_response(&text).expect("response");
    let value = serde_json::to_value(&response).expect("json");
    let outputs = value["template"]["outputs"].as_array().expect("outputs");
    assert_eq!(outputs.len(), 3);
    let last = outputs[2]["simpleText"]["text"].as_str().expect("text");
    assert!(last.ends_with("(이하 생략)"), "{last}");
    assert!(outputs.iter().all(|output| {
        output["simpleText"]["text"]
            .as_str()
            .expect("text")
            .chars()
            .count()
            <= 1000
    }));
}
