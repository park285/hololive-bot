use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use hololive_shared::httpserver::{Extra, Reply, Route};
use http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderName, HeaderValue, REFERRER_POLICY,
    X_CONTENT_TYPE_OPTIONS,
};
use http::request::Parts;
use http::{Method, StatusCode};

use crate::bot::formatter::{self, LIVE_PAGE_PATH};
use crate::bot::handlers::stream_map::live_collab_videos;
use crate::bot::handlers::{CollabMembersReader, ListReply, LiveQueryReader};
use crate::bot::livequery::{self, Scope, Status};

const HEADER_ROBOTS: HeaderName = HeaderName::from_static("x-robots-tag");
const PAGE_CSP: &str = "default-src 'none'; img-src https://i.ytimg.com; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const PAGE_CACHE: &str = "public, max-age=30";
const NO_LIVE: &str = "현재 방송 중인 멤버가 없습니다.";
const LIVE_UNAVAILABLE: &str = "현재 방송 상태를 확인할 수 없습니다.";
const PAGE_STYLE: &str = "body{margin:0;font-family:system-ui,-apple-system,sans-serif;background:#fff;color:#111}\
h1{font-size:18px;margin:0;padding:16px;border-bottom:1px solid #e5e5e5}\
ul{list-style:none;margin:0;padding:0}\
li a,li div.row{display:flex;gap:12px;padding:12px 16px;border-bottom:1px solid #f0f0f0;color:inherit;text-decoration:none}\
img{width:128px;height:72px;object-fit:cover;border-radius:6px;flex:none;background:#eee}\
strong{display:block;font-size:15px}\
p{margin:4px 0 0;font-size:13px;line-height:1.45;color:#555;word-break:break-word}\
.empty{padding:24px 16px;color:#555}\
@media (prefers-color-scheme:dark){body{background:#111;color:#eee}h1,li a,li div.row{border-color:#2a2a2a}p,.empty{color:#aaa}img{background:#222}}";

pub struct LivePage<Q, C> {
    live: Q,
    collabs: C,
}

impl<Q, C> LivePage<Q, C>
where
    Q: LiveQueryReader + 'static,
    C: CollabMembersReader + 'static,
{
    pub const fn new(live: Q, collabs: C) -> Self {
        Self { live, collabs }
    }

    async fn respond(&self, closing: &AtomicBool) -> Reply {
        if closing.load(Ordering::Acquire) {
            return status_reply(StatusCode::SERVICE_UNAVAILABLE);
        }
        let request = livequery::Request {
            scope: Scope::All,
            limit: livequery::MAX_ITEMS,
        };
        let snapshot = match self.live.query(&request).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                tracing::warn!(error = %error, "live page query failed");
                return status_reply(StatusCode::SERVICE_UNAVAILABLE);
            }
        };
        let videos = live_collab_videos(&snapshot.items);
        let collabs = match self.collabs.display_names(&videos).await {
            Ok(collabs) => collabs,
            Err(error) => {
                tracing::warn!(error = %error, "live page collab lookup failed");
                return status_reply(StatusCode::SERVICE_UNAVAILABLE);
            }
        };
        let list = formatter::live_list(&snapshot, &collabs, usize::MAX);
        page_reply(render_page(list.as_ref(), snapshot.status))
    }
}

pub fn extra<Q, C>(page: Arc<LivePage<Q, C>>, closing: Arc<AtomicBool>) -> Extra
where
    Q: LiveQueryReader + 'static,
    C: CollabMembersReader + 'static,
{
    Arc::new(move |parts: &Parts| {
        if !matches!(parts.method, Method::GET | Method::HEAD) || parts.uri.path() != LIVE_PAGE_PATH
        {
            return None;
        }
        let page = Arc::clone(&page);
        let closing = Arc::clone(&closing);
        Some(Route::streamed(Box::new(move |body| {
            drop(body);
            Box::pin(async move { page.respond(&closing).await })
        })))
    })
}

pub fn render_page(list: Option<&ListReply>, status: Status) -> String {
    let empty = if status == Status::Complete {
        NO_LIVE
    } else {
        LIVE_UNAVAILABLE
    };
    let title = list.map_or(empty, |list| list.title.as_str());
    let mut html = String::with_capacity(4096);
    let _ = write!(
        html,
        "<!doctype html><html lang=\"ko\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"robots\" content=\"noindex\"><title>{}</title><style>{PAGE_STYLE}</style></head><body><h1>{}</h1>",
        escape(title),
        escape(title)
    );
    match list {
        Some(list) => {
            html.push_str("<ul>");
            for entry in &list.entries {
                let row = format!(
                    "<img src=\"{}\" alt=\"\" loading=\"lazy\" width=\"128\" height=\"72\"><div><strong>{}</strong><p>{}</p></div>",
                    escape(&entry.image_url),
                    escape(&entry.title),
                    escape(&entry.description)
                );
                if entry.link.starts_with("https://") {
                    let _ = write!(
                        html,
                        "<li><a href=\"{}\" rel=\"noopener noreferrer\">{row}</a></li>",
                        escape(&entry.link)
                    );
                } else {
                    let _ = write!(html, "<li><div class=\"row\">{row}</div></li>");
                }
            }
            html.push_str("</ul>");
        }
        None => {
            let _ = write!(html, "<p class=\"empty\">{}</p>", escape(empty));
        }
    }
    html.push_str("</body></html>");
    html
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn page_reply(html: String) -> Reply {
    let mut reply = http::Response::new(Bytes::from(html));
    let headers = reply.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(PAGE_CACHE));
    headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(PAGE_CSP));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(HEADER_ROBOTS, HeaderValue::from_static("noindex"));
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
