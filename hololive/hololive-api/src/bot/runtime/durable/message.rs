use iris_client::Error as IrisError;
use iris_client::webhook::{Message, decode_message};

use crate::bot::official;

pub enum Inbound {
    Iris(Box<Message>),
    Official(official::Message),
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("decode iris webhook: {0}")]
    Iris(#[from] IrisError),
    #[error("decode kakao official message: {0}")]
    Official(#[from] serde_json::Error),
}

pub fn decode_stored_message(message_id: &str, raw: &str) -> Result<Inbound, DecodeError> {
    if official::is_message_identity(message_id) {
        return Ok(Inbound::Official(serde_json::from_str(raw)?));
    }
    Ok(Inbound::Iris(Box::new(decode_message(raw.as_bytes())?)))
}
