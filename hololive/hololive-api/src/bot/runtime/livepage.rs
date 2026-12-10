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

use crate::bot::formatter::{self, LIVE_PAGE_PATH, LivePageView, LiveRow};
use crate::bot::handlers::stream_map::live_collab_videos;
use crate::bot::handlers::{CollabMembersReader, LiveQueryReader};
use crate::bot::livequery::{self, Scope, Status};

const HEADER_ROBOTS: HeaderName = HeaderName::from_static("x-robots-tag");
const PAGE_CSP: &str = "default-src 'none'; img-src https://i.ytimg.com; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const PAGE_CACHE: &str = "public, max-age=30";
const NO_LIVE: &str = "현재 방송 중인 멤버가 없습니다.";
const LIVE_UNAVAILABLE: &str = "현재 방송 상태를 확인할 수 없습니다.";
const PAGE_STYLE: &str = ":root{--bg:#f5f6f8;--card:#fff;--fg:#14161a;--muted:#6b7280;--line:#e6e8ec;--accent:#ff3b47;--chip:#eef0f4}@media (prefers-color-scheme:dark){:root{--bg:#0f1115;--card:#181b21;--fg:#eceef2;--muted:#9aa1ad;--line:#262a32;--chip:#232731}}*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--fg);font:15px/1.5 Pretendard,\"Apple SD Gothic Neo\",\"Noto Sans KR\",\"Malgun Gothic\",system-ui,sans-serif;-webkit-text-size-adjust:100%}.wrap{max-width:960px;margin:0 auto;padding:0 16px}.top{position:sticky;top:0;z-index:1;background:var(--bg);border-bottom:1px solid var(--line)}.top .wrap{display:flex;align-items:center;gap:12px;padding-top:14px;padding-bottom:12px}.head{flex:1;min-width:0}.brand{margin:0;font-size:12px;font-weight:700;letter-spacing:.08em;color:var(--accent)}h1{margin:2px 0 0;font-size:20px;font-weight:800;display:flex;align-items:center;gap:8px}h1 em{font-style:normal;color:var(--accent)}.dot{flex:none;width:10px;height:10px;border-radius:50%;background:var(--accent);box-shadow:0 0 0 4px rgba(255,59,71,.22)}.meta{margin:2px 0 0;font-size:13px;color:var(--muted)}.reload{flex:none;font-size:13px;font-weight:600;color:var(--fg);text-decoration:none;padding:8px 14px;border-radius:999px;background:var(--chip)}.grid{list-style:none;margin:16px 0;padding:0;display:grid;gap:12px}.card{display:flex;gap:12px;height:100%;padding:10px;border-radius:14px;background:var(--card);color:inherit;text-decoration:none;border:1px solid var(--line)}.thumb{position:relative;flex:0 0 42%;max-width:200px;aspect-ratio:16/9;border-radius:10px;overflow:hidden;background:var(--chip)}.thumb img{display:block;width:100%;height:100%;object-fit:cover}.badge{position:absolute;left:6px;top:6px;padding:1px 6px;border-radius:4px;background:var(--accent);color:#fff;font-size:10px;font-weight:800;letter-spacing:.06em}.elapsed{position:absolute;right:6px;bottom:6px;padding:1px 6px;border-radius:4px;background:rgba(0,0,0,.72);color:#fff;font-size:11px;font-weight:600}.body{display:flex;flex-direction:column;min-width:0;gap:2px}.name{font-size:15px;font-weight:700;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}.title{font-size:13px;color:var(--muted);display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden;word-break:break-word}.collab{margin-top:auto;align-self:flex-start;max-width:100%;font-size:12px;padding:2px 8px;border-radius:999px;background:var(--chip);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}@media (min-width:640px){.grid{grid-template-columns:repeat(2,1fr)}.card{flex-direction:column}.thumb{flex:none;max-width:none;width:100%}}@media (min-width:960px){.grid{grid-template-columns:repeat(3,1fr)}}.empty{margin:64px 0;text-align:center;color:var(--muted)}footer{padding-bottom:32px;font-size:12px;color:var(--muted)}";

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
            Ok(snapshot) => snapshot.without_always_on(),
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
        page_reply(render_page(
            &formatter::live_page(&snapshot, &collabs),
            snapshot.status,
        ))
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

pub fn render_page(view: &LivePageView, status: Status) -> String {
    let mut html = String::with_capacity(2048 + view.rows.len() * 640);
    let _ = write!(
        html,
        "<!doctype html><html lang=\"ko\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1,viewport-fit=cover\">\
<meta name=\"robots\" content=\"noindex\"><meta name=\"color-scheme\" content=\"light dark\">\
<title>방송 중 {members}명 · 홀로봇</title><style>{PAGE_STYLE}</style></head><body>\
<header class=\"top\"><div class=\"wrap\"><div class=\"head\"><p class=\"brand\">홀로봇</p>\
<h1><span class=\"dot\" aria-hidden=\"true\"></span>지금 방송 중 <em>{members}</em>명</h1>\
<p class=\"meta\">{updated} 기준 (KST)</p></div><a class=\"reload\" href=\"{LIVE_PAGE_PATH}\">새로고침</a></div></header>\
<main class=\"wrap\">",
        members = escape(&view.members),
        updated = escape(&view.updated_at),
    );
    if view.rows.is_empty() {
        let empty = if status == Status::Complete {
            NO_LIVE
        } else {
            LIVE_UNAVAILABLE
        };
        let _ = write!(html, "<p class=\"empty\">{empty}</p>");
    } else {
        html.push_str("<ul class=\"grid\">");
        for row in &view.rows {
            push_row(&mut html, row);
        }
        html.push_str("</ul>");
    }
    html.push_str("</main><footer class=\"wrap\">누르면 YouTube 방송으로 이동합니다. 사흘 넘게 이어지는 상시 방송은 표시하지 않습니다.</footer></body></html>");
    html
}

fn push_row(html: &mut String, row: &LiveRow) {
    let (open, close) = if row.link.starts_with("https://") {
        (
            format!(
                "<a class=\"card\" href=\"{}\" rel=\"noopener noreferrer\">",
                escape(&row.link)
            ),
            "</a>",
        )
    } else {
        ("<div class=\"card\">".to_owned(), "</div>")
    };
    let _ = write!(
        html,
        "<li>{open}<span class=\"thumb\"><img src=\"{}\" alt=\"\" loading=\"lazy\" width=\"320\" height=\"180\">\
<span class=\"badge\">LIVE</span>",
        escape(&row.thumbnail)
    );
    if !row.elapsed.is_empty() {
        let _ = write!(
            html,
            "<span class=\"elapsed\">{}</span>",
            escape(&row.elapsed)
        );
    }
    let _ = write!(
        html,
        "</span><span class=\"body\"><strong class=\"name\">{}</strong><span class=\"title\">{}</span>",
        escape(&row.name),
        escape(&row.title)
    );
    if !row.collabs.is_empty() {
        let _ = write!(
            html,
            "<span class=\"collab\">with {}</span>",
            escape(&row.collabs)
        );
    }
    let _ = write!(html, "</span>{close}</li>");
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
