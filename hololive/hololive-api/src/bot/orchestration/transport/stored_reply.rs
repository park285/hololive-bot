use bytes::Bytes;
use hololive_store::iris::Outcome;
use iris_client::{
    Client, ClientRequestId, Error as IrisError, MediaContentType, ReissueFailure, ReplyFile,
    ReplyMeta, ReplyPayload, ReplyReceipt, send_with_reissue,
};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::reply_request_id::reissued_reply_client_request_id;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoredReplyKind {
    Text,
    RichText,
    Image,
    Images,
    TextFile,
}

impl StoredReplyKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::RichText => "richtext",
            Self::Image => "image",
            Self::Images => "images",
            Self::TextFile => "text_file",
        }
    }
}

impl Serialize for StoredReplyKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for StoredReplyKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "text" => Ok(Self::Text),
            "richtext" => Ok(Self::RichText),
            "image" => Ok(Self::Image),
            "images" => Ok(Self::Images),
            "text_file" => Ok(Self::TextFile),
            other => Err(D::Error::custom(format!(
                "unsupported stored reply kind {other:?}"
            ))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredReply {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file_name: String,
    pub kind: StoredReplyKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image_content_type: String,
}

pub trait ReplyClient: Send + Sync {
    fn send_reply(
        &self,
        room: &str,
        payload: ReplyPayload<'_>,
        meta: &ReplyMeta,
    ) -> impl Future<Output = Result<ReplyReceipt, IrisError>> + Send;
}

impl ReplyClient for Client {
    fn send_reply(
        &self,
        room: &str,
        payload: ReplyPayload<'_>,
        meta: &ReplyMeta,
    ) -> impl Future<Output = Result<ReplyReceipt, IrisError>> + Send {
        Self::send_reply(self, room, payload, meta)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("stored reply is invalid: {0}")]
    InvalidPayload(#[from] serde_json::Error),
    #[error("invalid reply input: {0}")]
    InvalidInput(#[from] IrisError),
    #[error("iris delivery failed: {0}")]
    Iris(IrisError),
    #[error("iris reply outcome unknown: {0}")]
    OutcomeUnknown(String),
}

pub async fn dispatch_stored_reply<C: ReplyClient>(
    client: &C,
    room: &str,
    (payload, images): (&[u8], &[Bytes]),
    client_request_id: &str,
) -> Result<String, TransportError> {
    let reply: StoredReply = serde_json::from_slice(payload)?;
    let prepared = PreparedPayload::prepare(&reply, images)?;

    let accepted = send_with_reissue(
        client_request_id,
        reissued_reply_client_request_id,
        IrisError::is_reissuable_reply,
        |generation_id, _| {
            let payload = prepared.payload();
            let meta = reply_meta(&reply);
            async move {
                let meta = meta.with_client_request_id(ClientRequestId::new(generation_id)?);
                client.send_reply(room, payload, &meta).await
            }
        },
    )
    .await
    .map_err(classify_reissue_failure)?;

    Ok(accepted.into_request_id().into_string())
}

fn reply_meta(reply: &StoredReply) -> ReplyMeta {
    let meta = ReplyMeta::new();
    if reply.thread_id.is_empty() {
        meta
    } else {
        meta.with_thread_id(reply.thread_id.clone())
    }
}

fn parse_image_content_type(raw: &str) -> Result<Option<MediaContentType>, TransportError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    MediaContentType::parse(trimmed)
        .map(Some)
        .map_err(TransportError::InvalidInput)
}

enum PreparedPayload<'a> {
    Text(&'a str),
    RichText(&'a str),
    Image {
        data: Bytes,
        content_type: Option<MediaContentType>,
    },
    Images(&'a [Bytes]),
    TextFile(ReplyFile),
}

impl<'a> PreparedPayload<'a> {
    fn prepare(reply: &'a StoredReply, images: &'a [Bytes]) -> Result<Self, TransportError> {
        let image_type = parse_image_content_type(&reply.image_content_type)?;
        Ok(match (reply.kind, images) {
            (StoredReplyKind::Text, []) => Self::Text(&reply.message),
            (StoredReplyKind::RichText, []) => Self::RichText(&reply.message),
            (StoredReplyKind::Image, [data]) => Self::Image {
                data: data.clone(),
                content_type: image_type,
            },
            (StoredReplyKind::Images, [_, ..]) => Self::Images(images),
            (StoredReplyKind::TextFile, []) => Self::TextFile(ReplyFile::new(
                reply.file_name.clone(),
                "text/plain",
                Bytes::copy_from_slice(reply.message.as_bytes()),
            )?),
            _ => {
                return Err(TransportError::InvalidPayload(serde_json::Error::custom(
                    "stored reply media count mismatch",
                )));
            }
        })
    }

    fn payload(&self) -> ReplyPayload<'_> {
        match self {
            Self::Text(text) => ReplyPayload::text(text, &[]),
            Self::RichText(markdown) => ReplyPayload::rich_text(markdown, &[]),
            Self::Image { data, content_type } => {
                ReplyPayload::image(data.clone(), content_type.clone())
            }
            Self::Images(batch) => ReplyPayload::multiple_images(batch),
            Self::TextFile(file) => ReplyPayload::file(file),
        }
    }
}

fn classify_reissue_failure<D: std::fmt::Display>(
    failure: ReissueFailure<IrisError, D>,
) -> TransportError {
    match failure {
        ReissueFailure::Rejected { error, .. } | ReissueFailure::Exhausted { error } => {
            classify_iris_error(error)
        }
        ReissueFailure::Underivable {
            conflict, error, ..
        } => TransportError::Iris(IrisError::invalid_input(format!(
            "reissue after conflict ({conflict}): {error}"
        ))),
        other => TransportError::Iris(IrisError::invalid_input(other.to_string())),
    }
}

fn classify_iris_error(error: IrisError) -> TransportError {
    match Outcome::from(&error) {
        Outcome::Failed => TransportError::Iris(error),
        Outcome::OutcomeUnknown | Outcome::TransportAmbiguous => {
            TransportError::OutcomeUnknown(error.to_string())
        }
    }
}
