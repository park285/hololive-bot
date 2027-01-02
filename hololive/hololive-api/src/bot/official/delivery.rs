use hololive_store::kakaosender;
use kakaotalk_bot_runtime::{CallbackPermit, DeliveryOutcome, Sender};
use serde::Deserialize;

use super::reply::{CallbackReply, PushReply};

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
    classify_for("callback", &attempt.outcome)
}

async fn push(sender: &Sender, room_id: &str, reply: &PushReply) -> Delivery {
    match kakaosender::group_key(room_id) {
        Ok(key) => classify_for("push", &sender.send_message(&key, &reply.response).await),
        Err(error) => Delivery::Failed(format!("kakao push room is invalid: {error}")),
    }
}

pub fn classify(outcome: &DeliveryOutcome) -> Delivery {
    classify_for("official", outcome)
}

fn classify_for(route: &'static str, outcome: &DeliveryOutcome) -> Delivery {
    match outcome {
        DeliveryOutcome::AllSent(receipt) if receipt.sent > 0 => Delivery::Delivered,
        DeliveryOutcome::PartialSuccess(receipt) => Delivery::Failed(format!(
            "kakao {route} partially delivered sent={} total={}",
            receipt.sent, receipt.total
        )),
        DeliveryOutcome::AllSent(receipt) | DeliveryOutcome::AllFailed(receipt) => {
            Delivery::Failed(format!(
                "kakao {route} delivered nothing sent={} total={}",
                receipt.sent, receipt.total
            ))
        }
        DeliveryOutcome::NotSent { detail } => {
            Delivery::NotSent(format!("kakao {route} not sent: {detail}"))
        }
        DeliveryOutcome::Rejected(error) => Delivery::Failed(format!(
            "kakao {route} rejected status={} code={}",
            error.status.as_u16(),
            error.code
        )),
        DeliveryOutcome::OutcomeUnknown(error) => {
            Delivery::Unknown(format!("kakao {route} outcome unknown: {error}"))
        }
        DeliveryOutcome::TokenExpired { .. } => {
            Delivery::Failed(format!("kakao {route} token expired"))
        }
        DeliveryOutcome::TokenUnavailable { state } => {
            Delivery::Failed(format!("kakao {route} token unavailable state={state:?}"))
        }
        _ => Delivery::Unknown(format!("kakao {route} outcome is not recognized")),
    }
}
