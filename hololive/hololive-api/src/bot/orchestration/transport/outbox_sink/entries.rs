use bytes::Bytes;
use hololive_bot_commands::handlers::SendError;
use hololive_bot_durability::durability::ReplyOutboxEntry;
use hololive_store::template::Format;

use super::super::reply_request_id::{REPLY_PHASE, reply_client_request_id};
use super::super::stored_reply::{StoredReply, StoredReplyKind};
use crate::bot::official::PushReply;

pub const MAX_TEXT_FILE_BYTES: usize = 30 << 20;

pub struct EmissionSpec<'a> {
    pub room: &'a str,
    pub identity: &'a str,
    pub ordinal: u64,
    pub format: Format,
    pub reply: StoredReply,
}
pub(super) fn text_entry(mut spec: EmissionSpec<'_>) -> Result<ReplyOutboxEntry, SendError> {
    let rich_text = matches!(spec.format, Format::RichText);
    spec.reply.kind = if rich_text {
        StoredReplyKind::RichText
    } else {
        StoredReplyKind::Text
    };
    if !rich_text {
        spec.reply.message = kakaoformat::render(&spec.reply.message);
    }
    stored_entry(&spec)
}

pub(super) fn images_entry(
    mut spec: EmissionSpec<'_>,
    images: &[Bytes],
    content_type: Option<&str>,
) -> Result<ReplyOutboxEntry, SendError> {
    if images.is_empty() || images.iter().any(Bytes::is_empty) {
        return Err(SendError::Failed(
            "send images: empty image or album".to_owned(),
        ));
    }
    if images.len() == 1 {
        spec.reply.kind = StoredReplyKind::Image;
        if let Some(mime) = content_type {
            mime.trim().clone_into(&mut spec.reply.image_content_type);
        }
    } else {
        spec.reply.kind = StoredReplyKind::Images;
    }
    let mut entry = stored_entry(&spec)?;
    entry.images = images.to_vec();
    Ok(entry)
}

pub(super) fn text_file_entry(mut spec: EmissionSpec<'_>) -> Result<ReplyOutboxEntry, SendError> {
    if spec.reply.message.is_empty() || spec.reply.message.len() > MAX_TEXT_FILE_BYTES {
        return Err(SendError::Failed(
            "send text file: invalid payload size".to_owned(),
        ));
    }
    spec.reply.kind = StoredReplyKind::TextFile;
    stored_entry(&spec)
}

pub(super) fn push_entry(
    room: &str,
    slot: (&str, u64),
    reply: &PushReply,
) -> Result<ReplyOutboxEntry, SendError> {
    let payload = serde_json::to_string(reply)
        .map_err(|error| SendError::Failed(format!("encode kakao push reply: {error}")))?;
    outbox_entry(room, slot.0, slot.1, payload)
}

fn stored_entry(spec: &EmissionSpec<'_>) -> Result<ReplyOutboxEntry, SendError> {
    let payload = serde_json::to_string(&spec.reply)
        .map_err(|error| SendError::Failed(format!("encode stored reply: {error}")))?;
    outbox_entry(spec.room, spec.identity, spec.ordinal, payload)
}

pub(super) fn outbox_entry(
    room: &str,
    identity: &str,
    ordinal: u64,
    payload: String,
) -> Result<ReplyOutboxEntry, SendError> {
    let identity = identity.trim();
    if identity.is_empty() {
        return Err(SendError::Failed(
            "reply identity is not configured".to_owned(),
        ));
    }
    let client_request_id = reply_client_request_id(identity, ordinal);
    if client_request_id.is_empty() {
        return Err(SendError::Failed(
            "reply client request id could not be derived".to_owned(),
        ));
    }
    Ok(ReplyOutboxEntry {
        message_id: identity.to_owned(),
        phase: REPLY_PHASE.to_owned(),
        ordinal,
        room_id: room.to_owned(),
        payload,
        images: Vec::new(),
        client_request_id,
    })
}

pub(super) fn empty_reply(thread_id: &str, message: &str) -> StoredReply {
    StoredReply {
        file_name: String::new(),
        kind: StoredReplyKind::Text,
        message: message.to_owned(),
        thread_id: thread_id.to_owned(),
        image_content_type: String::new(),
    }
}
