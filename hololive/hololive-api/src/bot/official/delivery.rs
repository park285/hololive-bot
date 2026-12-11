use hololive_shared::kakaobot;
use kakaotalk_bot_runtime::{CallbackPermit, DeliveryOutcome, Sender};
use serde::Deserialize;

use super::{CallbackReply, PushReply};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    Delivered,
    NotSent(String),
    Failed(String),
    Unknown(String),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Staged {
    Callback(CallbackReply),
    Push(PushReply),
}

pub async fn deliver(sender: &Sender, room_id: &str, payload: &[u8]) -> Delivery {
    match serde_json::from_slice(payload) {
        Ok(Staged::Callback(reply)) => reply_callback(sender, reply).await,
        Ok(Staged::Push(reply)) => push(sender, room_id, &reply).await,
        Err(error) => Delivery::Unknown(format!("kakao official payload is invalid: {error}")),
    }
}

async fn reply_callback(sender: &Sender, reply: CallbackReply) -> Delivery {
    let token = match reply.callback.restore() {
        Ok(token) => token,
        Err(error) => {
            return Delivery::Unknown(format!("kakao callback token is invalid: {error}"));
        }
    };
    let attempt = sender
        .reply(CallbackPermit::from_token(token), &reply.response)
        .await;
    classify(&attempt.outcome)
}

async fn push(sender: &Sender, room_id: &str, reply: &PushReply) -> Delivery {
    match kakaobot::group_key(room_id) {
        Ok(key) => classify(&sender.send_message(&key, &reply.response).await),
        Err(error) => Delivery::Failed(format!("kakao push room is invalid: {error}")),
    }
}

pub fn classify(outcome: &DeliveryOutcome) -> Delivery {
    match outcome {
        DeliveryOutcome::AllSent(_) => Delivery::Delivered,
        DeliveryOutcome::PartialSuccess(receipt) => Delivery::Failed(format!(
            "kakao callback partially delivered sent={} total={}",
            receipt.sent, receipt.total
        )),
        DeliveryOutcome::AllFailed(receipt) => Delivery::Failed(format!(
            "kakao callback delivered nothing sent={} total={}",
            receipt.sent, receipt.total
        )),
        DeliveryOutcome::NotSent { detail } => {
            Delivery::NotSent(format!("kakao callback not sent: {detail}"))
        }
        DeliveryOutcome::Rejected(error) => Delivery::Failed(format!(
            "kakao callback rejected status={} code={}",
            error.status.as_u16(),
            error.code
        )),
        DeliveryOutcome::OutcomeUnknown(error) => {
            Delivery::Unknown(format!("kakao callback outcome unknown: {error}"))
        }
        DeliveryOutcome::TokenExpired { .. } => {
            Delivery::Failed("kakao callback token expired".to_owned())
        }
        DeliveryOutcome::TokenUnavailable { state } => {
            Delivery::Failed(format!("kakao callback token unavailable state={state:?}"))
        }
        _ => Delivery::Unknown("kakao callback outcome is not recognized".to_owned()),
    }
}
