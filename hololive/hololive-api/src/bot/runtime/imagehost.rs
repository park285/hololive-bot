use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use hololive_bot_durability::durability::{OfficialImageRepository, StoredImage};
use hololive_shared::httpserver::{Extra, Reply, Route};
use http::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderName, HeaderValue, X_CONTENT_TYPE_OPTIONS};
use http::request::Parts;
use http::{Method, StatusCode};

use crate::bot::official::{IMAGE_PATH_PREFIX, parse_image_path};

const HEADER_ROBOTS: HeaderName = HeaderName::from_static("x-robots-tag");
const ROBOTS_VALUE: &str = "noindex, noimageindex";
const IMMUTABLE_CACHE: &str = "public, max-age=604800, immutable";

pub fn extra(images: OfficialImageRepository, closing: Arc<AtomicBool>) -> Extra {
    Arc::new(move |parts: &Parts| route_for(parts, &images, &closing))
}

fn route_for(
    parts: &Parts,
    images: &OfficialImageRepository,
    closing: &Arc<AtomicBool>,
) -> Option<Route> {
    if !matches!(parts.method, Method::GET | Method::HEAD) {
        return None;
    }
    let path = parts.uri.path();
    if !path.starts_with(IMAGE_PATH_PREFIX) {
        return None;
    }
    let target = parse_image_path(path);
    let images = images.clone();
    let closing = Arc::clone(closing);
    Some(Route::streamed(Box::new(move |body| {
        drop(body);
        Box::pin(async move {
            if closing.load(Ordering::Acquire) {
                return status_reply(StatusCode::SERVICE_UNAVAILABLE);
            }
            let Some((digest, kind)) = target else {
                return status_reply(StatusCode::NOT_FOUND);
            };
            match images.get(digest).await {
                Ok(Some(image)) if image.kind == kind => image_reply(image),
                Ok(_) => status_reply(StatusCode::NOT_FOUND),
                Err(error) => {
                    tracing::warn!(error = %error, "kakao official image lookup failed");
                    status_reply(StatusCode::SERVICE_UNAVAILABLE)
                }
            }
        })
    })))
}

fn image_reply(image: StoredImage) -> Reply {
    let mut reply = http::Response::new(image.bytes);
    let headers = reply.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static(image.kind.content_type()),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(IMMUTABLE_CACHE));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(HEADER_ROBOTS, HeaderValue::from_static(ROBOTS_VALUE));
    reply
}

fn status_reply(status: StatusCode) -> Reply {
    let mut reply = http::Response::new(Bytes::new());
    *reply.status_mut() = status;
    reply
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    reply
}
