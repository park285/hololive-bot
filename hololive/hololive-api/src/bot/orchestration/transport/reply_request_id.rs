use hololive_shared::sha256::sha256;
use hololive_shared::youtube::hex;
use iris_client::{ReissueError, reissued_client_request_id, validate_client_request_id};

const REPLY_ID_SERVICE: &str = "hololive";
const REPLY_ID_SCHEMA_VERSION: &str = "v1";
pub const REPLY_PHASE: &str = "reply";

pub fn reply_client_request_id(message_id: &str, ordinal: u64) -> String {
    let trimmed = message_id.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let candidate = format_reply_id(trimmed, ordinal);
    if validate_client_request_id(&candidate).is_ok() {
        return candidate;
    }
    format_reply_id(&hashed_reply_id_token(trimmed), ordinal)
}

pub fn reissued_reply_client_request_id(
    client_request_id: &str,
    generation: u32,
) -> Result<String, ReissueError> {
    let trimmed = client_request_id.trim();
    match reissued_client_request_id(trimmed, generation) {
        Ok(candidate) => Ok(candidate),
        Err(
            err @ (ReissueError::EmptyBase
            | ReissueError::GenerationOutOfRange { .. }
            | ReissueError::BaseAlreadyReissued { .. }),
        ) => Err(err),
        Err(ReissueError::InvalidCandidate(_)) => {
            let fallback_base = format_reply_id(&hashed_reply_id_token(trimmed), 0);
            reissued_client_request_id(&fallback_base, generation)
        }
        Err(other) => Err(other),
    }
}

fn format_reply_id(token: &str, ordinal: u64) -> String {
    format!("{REPLY_ID_SERVICE}:{REPLY_ID_SCHEMA_VERSION}:{token}:{REPLY_PHASE}:{ordinal}")
}

fn hashed_reply_id_token(message_id: &str) -> String {
    let digest = sha256(message_id.as_bytes());
    format!("h{}", hex(&digest[..16]))
}
