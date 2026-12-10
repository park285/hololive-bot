use kakaotalk_bot_runtime::{CallbackPermit, DeliveryOutcome, Sender};

use super::CallbackReply;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    Delivered,
    NotSent(String),
    Failed(String),
    Unknown(String),
}

pub async fn deliver(sender: &Sender, payload: &[u8]) -> Delivery {
    let reply: CallbackReply = match serde_json::from_slice(payload) {
        Ok(reply) => reply,
        Err(error) => {
            return Delivery::Unknown(format!("kakao callback payload is invalid: {error}"));
        }
    };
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
