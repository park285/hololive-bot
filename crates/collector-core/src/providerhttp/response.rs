use std::pin::{Pin, pin};

use bytes::{Buf, BufMut, Bytes, BytesMut};
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass, Provider};
use hololive_shared::mediatype::is_json;
use http::header::{CONTENT_ENCODING, CONTENT_TYPE, RETRY_AFTER};
use http::{HeaderMap, Response, StatusCode};
use http_body_util::BodyExt;
use hyper::body::Body;

use super::{status, transport::transport_error};
use crate::collecterr::{BoxError, CollectError, MAX_DETAIL_BYTES};

const MAX_DRAIN_BYTES: usize = 64 << 10;

fn protocol(provider: Provider, problem: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::CollectionFailed,
        FailureClass::Protocol,
        format!("{} {problem}", provider.as_str()),
    )
}

fn header<'a>(headers: &'a HeaderMap, name: &http::HeaderName) -> Option<&'a str> {
    headers
        .get(name)
        .map(|value| value.to_str().unwrap_or("\u{FFFD}"))
}

fn check_headers(headers: &HeaderMap, provider: Provider) -> Result<(), CollectError> {
    let encoding = header(headers, &CONTENT_ENCODING).map_or("", str::trim);
    if !encoding.is_empty() && !encoding.eq_ignore_ascii_case("identity") {
        return Err(protocol(provider, "content encoding is unsupported"));
    }
    if !header(headers, &CONTENT_TYPE).is_some_and(is_json) {
        return Err(protocol(provider, "content type is not JSON"));
    }
    Ok(())
}

fn body_error(action: &str, error: impl Into<BoxError>) -> CollectError {
    let error = error.into();
    transport_error(action, error.as_ref())
}

async fn next_data<B>(body: &mut Pin<&mut B>) -> Option<Result<B::Data, B::Error>>
where
    B: Body,
{
    loop {
        match body.frame().await? {
            Ok(frame) => {
                if let Ok(data) = frame.into_data() {
                    return Some(Ok(data));
                }
            }
            Err(error) => return Some(Err(error)),
        }
    }
}

async fn excerpt<B>(body: &mut Pin<&mut B>, limit: usize) -> Result<Bytes, B::Error>
where
    B: Body,
{
    let mut collected = BytesMut::new();
    while collected.len() < limit {
        match next_data(body).await {
            Some(Ok(data)) => {
                let wanted = data.remaining().min(limit - collected.len());
                collected.put(data.take(wanted));
            }
            Some(Err(error)) => return Err(error),
            None => break,
        }
    }
    Ok(collected.freeze())
}

async fn drain<B>(body: &mut Pin<&mut B>)
where
    B: Body,
{
    let mut drained = 0;
    while drained < MAX_DRAIN_BYTES {
        match next_data(body).await {
            Some(Ok(data)) => drained += data.remaining(),
            Some(Err(_)) | None => return,
        }
    }
}

async fn read_error<B>(response: Response<B>, provider: Provider) -> CollectError
where
    B: Body,
    B::Error: Into<BoxError>,
{
    let (parts, body) = response.into_parts();
    let mut body = pin!(body);
    let read = excerpt(&mut body, MAX_DETAIL_BYTES).await;
    drain(&mut body).await;
    match read {
        Ok(bytes) => status::map_status(
            provider,
            parts.status.as_u16(),
            header(&parts.headers, &RETRY_AFTER).unwrap_or(""),
            &status::to_valid_utf8(&bytes),
        ),
        Err(error) => body_error(&format!("read {} error body", provider.as_str()), error),
    }
}

pub(super) async fn read_json<B>(
    response: Response<B>,
    provider: Provider,
    max_body: u64,
) -> Result<JsonDocument, CollectError>
where
    B: Body,
    B::Error: Into<BoxError>,
{
    if response.status() != StatusCode::OK {
        return Err(read_error(response, provider).await);
    }
    let (parts, body) = response.into_parts();
    let mut body = pin!(body);
    if let Err(error) = check_headers(&parts.headers, provider) {
        drain(&mut body).await;
        return Err(error);
    }
    let data = match httputil::read_limited(body.as_mut(), max_body).await {
        Ok(data) => data,
        Err(httputil::ReadError::TooLarge { .. }) => {
            drain(&mut body).await;
            return Err(CollectError::new(
                CollectionErrorCode::ResponseTooLarge,
                FailureClass::ResourceLimit,
                format!("{} response exceeds body limit", provider.as_str()),
            ));
        }
        Err(httputil::ReadError::Body(error)) => {
            return Err(body_error(&format!("read {}", provider.as_str()), error));
        }
    };
    JsonDocument::parse(data)
        .ok_or_else(|| protocol(provider, "response is not a single JSON document"))
}

#[cfg_attr(test, derive(Debug))]
pub struct JsonDocument(String);

impl JsonDocument {
    pub fn parse(body: Bytes) -> Option<Self> {
        let text = String::from_utf8(body.into()).ok()?;
        hololive_shared::strictjson::GO_SYNTAX
            .validate(&text)
            .ok()?;
        Some(Self(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}
