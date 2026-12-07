use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use hololive_shared::httpserver::{Extra, Reply, Route};
use http::header::{CACHE_CONTROL, HeaderName, HeaderValue, LOCATION, PRAGMA, USER_AGENT, VARY};
use http::request::Parts;
use http::{Method, StatusCode};

const SCRAPER_UA_MARKER: &str = "kakaotalk-scrap/";
const HEADER_REFERRER_POLICY: HeaderName = HeaderName::from_static("referrer-policy");
const HEADER_ROBOTS: HeaderName = HeaderName::from_static("x-robots-tag");
const ROBOTS_VALUE: &str = "noindex, nofollow, noarchive, nosnippet, noimageindex";

pub fn extra(closing: Arc<AtomicBool>) -> Extra {
    Arc::new(move |parts: &Parts| route_for(parts, &closing))
}

fn route_for(parts: &Parts, closing: &Arc<AtomicBool>) -> Option<Route> {
    if !matches!(parts.method, Method::GET | Method::HEAD) {
        return None;
    }
    let video_id = parts.uri.path().strip_prefix("/l/")?;
    if video_id.is_empty() || video_id.contains('/') {
        return None;
    }
    let video_id = video_id.to_owned();
    let user_agent = parts
        .headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let closing = Arc::clone(closing);
    Some(
        Route::new(Box::new(move |_| {
            Box::pin(async move {
                if closing.load(Ordering::Acquire) {
                    return status_reply(StatusCode::SERVICE_UNAVAILABLE);
                }
                respond(&video_id, &user_agent)
            })
        }))
        .with_body_limit(0),
    )
}

fn respond(video_id: &str, user_agent: &str) -> Reply {
    if !valid_youtube_video_id(video_id) {
        return short_link_reply(StatusCode::NOT_FOUND, None);
    }
    if user_agent.to_ascii_lowercase().contains(SCRAPER_UA_MARKER) {
        return short_link_reply(StatusCode::FORBIDDEN, None);
    }
    let location = format!("https://www.youtube.com/watch?v={video_id}");
    short_link_reply(StatusCode::FOUND, Some(&location))
}

fn valid_youtube_video_id(video_id: &str) -> bool {
    video_id.len() == 11
        && video_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn short_link_reply(status: StatusCode, location: Option<&str>) -> Reply {
    let mut reply = http::Response::new(Bytes::new());
    *reply.status_mut() = status;
    let headers = reply.headers_mut();
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("no-store, max-age=0"),
    );
    headers.insert(PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(
        HEADER_REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(VARY, HeaderValue::from_static("User-Agent"));
    headers.insert(HEADER_ROBOTS, HeaderValue::from_static(ROBOTS_VALUE));
    if let Some(target) = location
        && let Ok(value) = HeaderValue::from_str(target)
    {
        headers.insert(LOCATION, value);
    }
    reply
}

fn status_reply(status: StatusCode) -> Reply {
    let mut reply = http::Response::new(Bytes::new());
    *reply.status_mut() = status;
    reply
}
