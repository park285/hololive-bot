use std::future::Future;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use hololive_shared::iris::admitted_request_id;
use iris_client::{
    Client, Error as IrisError, FileOptions, ImageOptions, MediaContentType, ReissueFailure,
    ReplyAcceptedResponse, ReplyFile, ReplyMeta, TextOptions, send_with_reissue,
};
use serde::de::Error as _;
use serde::ser::SerializeSeq as _;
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

type ByteImages = Vec<Vec<u8>>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredReply {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file_name: String,
    pub kind: StoredReplyKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        serialize_with = "serialize_b64",
        deserialize_with = "deserialize_b64"
    )]
    pub image: Vec<u8>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        serialize_with = "serialize_b64_list",
        deserialize_with = "deserialize_b64_list"
    )]
    pub images: ByteImages,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image_content_type: String,
}

fn serialize_b64<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&STANDARD.encode(bytes))
}

fn deserialize_b64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
    let encoded = Option::<String>::deserialize(deserializer)?.unwrap_or_default();
    if encoded.is_empty() {
        return Ok(Vec::new());
    }
    STANDARD
        .decode(encoded.as_bytes())
        .map_err(D::Error::custom)
}

fn serialize_b64_list<S: Serializer>(items: &[Vec<u8>], serializer: S) -> Result<S::Ok, S::Error> {
    let mut seq = serializer.serialize_seq(Some(items.len()))?;
    for item in items {
        seq.serialize_element(&STANDARD.encode(item))?;
    }
    seq.end()
}

fn deserialize_b64_list<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ByteImages, D::Error> {
    let Some(items) = Option::<Vec<String>>::deserialize(deserializer)? else {
        return Ok(Vec::new());
    };
    items
        .into_iter()
        .map(|item| STANDARD.decode(item.as_bytes()).map_err(D::Error::custom))
        .collect()
}

pub trait ReplyClient: Send + Sync {
    fn send_message(
        &self,
        room: &str,
        message: &str,
        options: &TextOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send;

    fn send_rich_text(
        &self,
        room: &str,
        markdown: &str,
        options: &TextOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send;

    fn send_image(
        &self,
        room: &str,
        image: Bytes,
        options: &ImageOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send;

    fn send_multiple_images(
        &self,
        room: &str,
        images: &[Bytes],
        meta: &ReplyMeta,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send;

    fn send_file(
        &self,
        room: &str,
        file: &ReplyFile,
        options: &FileOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send;
}

impl ReplyClient for Client {
    fn send_message(
        &self,
        room: &str,
        message: &str,
        options: &TextOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        Self::send_message(self, room, message, options)
    }

    fn send_rich_text(
        &self,
        room: &str,
        markdown: &str,
        options: &TextOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        Self::send_rich_text(self, room, markdown, options)
    }

    fn send_image(
        &self,
        room: &str,
        image: Bytes,
        options: &ImageOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        Self::send_image(self, room, image, options)
    }

    fn send_multiple_images(
        &self,
        room: &str,
        images: &[Bytes],
        meta: &ReplyMeta,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        Self::send_multiple_images(self, room, images, meta)
    }

    fn send_file(
        &self,
        room: &str,
        file: &ReplyFile,
        options: &FileOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        Self::send_file(self, room, file, options)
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

impl TransportError {
    pub const fn is_outcome_unknown(&self) -> bool {
        matches!(self, Self::OutcomeUnknown(_))
    }
}

pub async fn dispatch_stored_reply<C: ReplyClient>(
    client: &C,
    room: &str,
    payload: &[u8],
    client_request_id: &str,
) -> Result<String, TransportError> {
    let reply: StoredReply = serde_json::from_slice(payload)?;
    let base_meta = reply_meta(&reply);
    let prepared = PreparedPayload::prepare(&reply)?;

    let accepted = send_with_reissue(
        client_request_id,
        reissued_reply_client_request_id,
        IrisError::is_pre_handoff_client_request_id_conflict,
        |generation_id, _| {
            let meta = base_meta.clone().with_client_request_id(generation_id);
            post_stored_reply(client, room, &prepared, meta)
        },
    )
    .await
    .map_err(classify_reissue_failure)?;

    admitted_request_id(&accepted)
        .map_err(|error| TransportError::OutcomeUnknown(error.to_string()))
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
    Images(Vec<Bytes>),
    TextFile(ReplyFile),
}

impl<'a> PreparedPayload<'a> {
    fn prepare(reply: &'a StoredReply) -> Result<Self, TransportError> {
        let image_type = parse_image_content_type(&reply.image_content_type)?;
        Ok(match reply.kind {
            StoredReplyKind::Text => Self::Text(&reply.message),
            StoredReplyKind::RichText => Self::RichText(&reply.message),
            StoredReplyKind::Image => Self::Image {
                data: Bytes::copy_from_slice(&reply.image),
                content_type: image_type,
            },
            StoredReplyKind::Images => Self::Images(
                reply
                    .images
                    .iter()
                    .map(|item| Bytes::copy_from_slice(item))
                    .collect(),
            ),
            StoredReplyKind::TextFile => Self::TextFile(ReplyFile::new(
                reply.file_name.clone(),
                "text/plain",
                Bytes::copy_from_slice(reply.message.as_bytes()),
            )?),
        })
    }
}

async fn post_stored_reply<C: ReplyClient>(
    client: &C,
    room: &str,
    payload: &PreparedPayload<'_>,
    meta: ReplyMeta,
) -> Result<ReplyAcceptedResponse, IrisError> {
    match payload {
        PreparedPayload::Text(message) => {
            client
                .send_message(room, message, &TextOptions::new().with_meta(meta))
                .await
        }
        PreparedPayload::RichText(markdown) => {
            client
                .send_rich_text(room, markdown, &TextOptions::new().with_meta(meta))
                .await
        }
        PreparedPayload::Image { data, content_type } => {
            let mut options = ImageOptions::new().with_meta(meta);
            if let Some(mime) = content_type {
                options = options.with_content_type(mime.clone());
            }
            client.send_image(room, data.clone(), &options).await
        }
        PreparedPayload::Images(batch) => client.send_multiple_images(room, batch, &meta).await,
        PreparedPayload::TextFile(file) => {
            client.send_file(room, file, &FileOptions::from(meta)).await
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
    if !error.is_not_sent() && error.is_transport() {
        return TransportError::OutcomeUnknown(format!(
            "reply admission response was not received: {error}"
        ));
    }
    if error.http_error_code()
        == Some(iris_client::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN)
    {
        return TransportError::OutcomeUnknown(error.to_string());
    }
    TransportError::Iris(error)
}
