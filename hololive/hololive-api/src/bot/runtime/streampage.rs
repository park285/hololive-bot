use std::collections::{HashMap, HashSet};
use std::fmt::{Display, Write as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use hololive_bot_commands::formatter::{
    self, LIVE_PAGE_PATH, MAX_PAGE_CHANNELS, PAGE_CHANNEL_PARAM, PAGE_DAYS_PARAM,
    SCHEDULE_PAGE_PATH, StreamPageView, StreamRow, UPCOMING_PAGE_PATH,
};
use hololive_bot_commands::handlers::schedule::{clamp_schedule_days, schedule_hours};
use hololive_bot_commands::handlers::stream_map::{
    collab_videos, live_collab_videos, to_formatter_streams,
};
use hololive_bot_commands::handlers::upcoming::{UPCOMING_HOURS, unique_channel_ids};
use hololive_bot_commands::handlers::{
    CollabMembersReader, LiveQueryReader, MemberLookup, StreamProvider,
};
use hololive_bot_commands::livequery::{self, Scope};
use hololive_bot_commands::matcher;
use hololive_shared::httpserver::{Extra, Reply, Route};
use hololive_shared::streampage;
use http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderName, HeaderValue, REFERRER_POLICY,
    X_CONTENT_TYPE_OPTIONS,
};
use http::request::Parts;
use http::{Method, StatusCode};
use time::OffsetDateTime;

const HEADER_ROBOTS: HeaderName = HeaderName::from_static("x-robots-tag");
const PAGE_CSP: &str = "default-src 'none'; img-src https://i.ytimg.com; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const PAGE_CACHE: &str = "public, max-age=30";
const PAGE_STYLE: &str = ":root{--bg:#f5f6f8;--card:#fff;--fg:#14161a;--muted:#6b7280;--line:#e6e8ec;--accent:#ff3b47;--soon:#4f5b6d;--chip:#eef0f4}@media (prefers-color-scheme:dark){:root{--bg:#0f1115;--card:#181b21;--fg:#eceef2;--muted:#9aa1ad;--line:#262a32;--soon:#5d6a7e;--chip:#232731}}*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--fg);font:15px/1.5 Pretendard,\"Apple SD Gothic Neo\",\"Noto Sans KR\",\"Malgun Gothic\",system-ui,sans-serif;-webkit-text-size-adjust:100%}.wrap{max-width:960px;margin:0 auto;padding:0 16px}.top{position:sticky;top:0;z-index:1;background:var(--bg);border-bottom:1px solid var(--line)}.top .wrap{display:flex;align-items:center;gap:12px;padding-top:14px;padding-bottom:12px}.head{flex:1;min-width:0}.brand{margin:0;font-size:12px;font-weight:700;letter-spacing:.08em;color:var(--accent)}h1{margin:2px 0 0;font-size:20px;font-weight:800;display:flex;align-items:center;gap:8px;flex-wrap:wrap}h1 em{font-style:normal;color:var(--accent)}.dot{flex:none;width:10px;height:10px;border-radius:50%;background:var(--accent);box-shadow:0 0 0 4px rgba(255,59,71,.22)}.meta{margin:2px 0 0;font-size:13px;color:var(--muted)}.reload{flex:none;font-size:13px;font-weight:600;color:var(--fg);text-decoration:none;padding:8px 14px;border-radius:999px;background:var(--chip)}.grid{list-style:none;margin:16px 0 32px;padding:0;display:grid;gap:12px}.card{display:flex;gap:12px;height:100%;padding:10px;border-radius:14px;background:var(--card);color:inherit;text-decoration:none;border:1px solid var(--line)}.thumb{position:relative;flex:0 0 42%;max-width:200px;aspect-ratio:16/9;border-radius:10px;overflow:hidden;background:var(--chip)}.thumb img{display:block;width:100%;height:100%;object-fit:cover}.badge{position:absolute;left:6px;top:6px;padding:1px 6px;border-radius:4px;background:var(--accent);color:#fff;font-size:10px;font-weight:800;letter-spacing:.06em}.badge.soon{background:var(--soon)}.when{position:absolute;right:6px;bottom:6px;padding:1px 6px;border-radius:4px;background:rgba(0,0,0,.72);color:#fff;font-size:11px;font-weight:600}.body{display:flex;flex-direction:column;min-width:0;gap:2px}.name{font-size:15px;font-weight:700;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}.note{font-size:12px;font-weight:700;color:var(--accent)}.title{font-size:13px;color:var(--muted);display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden;word-break:break-word}.collab{margin-top:auto;align-self:flex-start;max-width:100%;font-size:12px;padding:2px 8px;border-radius:999px;background:var(--chip);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}@media (min-width:640px){.grid{grid-template-columns:repeat(2,1fr)}.card{flex-direction:column}.thumb{flex:none;max-width:none;width:100%}}@media (min-width:960px){.grid{grid-template-columns:repeat(3,1fr)}}.empty{margin:64px 0;text-align:center;color:var(--muted)}";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Page {
    Live,
    Upcoming(Vec<String>),
    Schedule { channel_id: String, days: i64 },
    Picked(Vec<String>),
}

impl Page {
    fn route(parts: &Parts) -> Option<Self> {
        if !matches!(parts.method, Method::GET | Method::HEAD) {
            return None;
        }
        let query = parts.uri.query().unwrap_or_default();
        match parts.uri.path() {
            LIVE_PAGE_PATH => Some(Self::Live),
            UPCOMING_PAGE_PATH => channels(query).map(Self::Upcoming),
            SCHEDULE_PAGE_PATH => {
                let [channel_id] = <[String; 1]>::try_from(channels(query)?).ok()?;
                Some(Self::Schedule {
                    channel_id,
                    days: days(query)?,
                })
            }
            streampage::PATH => streampage::video_ids(query).map(Self::Picked),
            _ => None,
        }
    }

    fn href(&self) -> String {
        match self {
            Self::Live => Some(LIVE_PAGE_PATH.to_owned()),
            Self::Upcoming(channels) => formatter::upcoming_page_path(channels),
            Self::Schedule { channel_id, days } => formatter::schedule_page_path(channel_id, *days),
            Self::Picked(videos) => streampage::path(videos.iter().map(String::as_str)),
        }
        .unwrap_or_else(|| LIVE_PAGE_PATH.to_owned())
    }
}

fn params(query: &str) -> impl Iterator<Item = (&str, &str)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
}

fn channels(query: &str) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for (_, value) in params(query).filter(|(key, _)| *key == PAGE_CHANNEL_PARAM) {
        if !formatter::is_page_channel_id(value) {
            return None;
        }
        if out.iter().any(|seen| seen == value) {
            continue;
        }
        if out.len() == MAX_PAGE_CHANNELS {
            return None;
        }
        out.push(value.to_owned());
    }
    Some(out)
}

fn days(query: &str) -> Option<i64> {
    match params(query)
        .filter(|(key, _)| *key == PAGE_DAYS_PARAM)
        .last()
    {
        None => Some(clamp_schedule_days(0)),
        Some((_, value)) => value.parse::<i64>().ok().map(clamp_schedule_days),
    }
}

pub struct StreamPages<Q, S, C, L> {
    live: Q,
    streams: S,
    collabs: C,
    lookup: L,
}

impl<Q, S, C, L> StreamPages<Q, S, C, L>
where
    Q: LiveQueryReader + 'static,
    S: StreamProvider + 'static,
    C: CollabMembersReader + 'static,
    L: MemberLookup + 'static,
{
    pub const fn new(live: Q, streams: S, collabs: C, lookup: L) -> Self {
        Self {
            live,
            streams,
            collabs,
            lookup,
        }
    }

    pub fn route(self, closing: Arc<AtomicBool>) -> Extra {
        let pages = Arc::new(self);
        Arc::new(move |parts: &Parts| {
            let page = Page::route(parts)?;
            Some(Self::serve(Arc::clone(&pages), page, Arc::clone(&closing)))
        })
    }

    fn serve(pages: Arc<Self>, page: Page, closing: Arc<AtomicBool>) -> Route {
        Route::streamed(Box::new(move |body| {
            drop(body);
            Box::pin(async move { pages.respond(page, &closing).await })
        }))
    }

    async fn respond(&self, page: Page, closing: &AtomicBool) -> Reply {
        if closing.load(Ordering::Acquire) {
            return status_reply(StatusCode::SERVICE_UNAVAILABLE);
        }
        let view = match &page {
            Page::Live => self.live_view().await,
            Page::Upcoming(channels) => self.upcoming_view(channels).await,
            Page::Schedule { channel_id, days } => self.schedule_view(channel_id, *days).await,
            Page::Picked(videos) => self.picked_view(videos).await,
        };
        match view {
            Ok(view) => page_reply(render_page(&view, &page.href())),
            Err(status) => status_reply(status),
        }
    }

    async fn live_view(&self) -> Result<StreamPageView, StatusCode> {
        let request = livequery::Request {
            scope: Scope::All,
            limit: livequery::MAX_ITEMS,
        };
        let snapshot = self
            .live
            .query(&request)
            .await
            .map_err(|error| unavailable("live", &error))?
            .without_always_on();
        let collabs = self
            .collabs
            .display_names(&live_collab_videos(&snapshot.items))
            .await
            .map_err(|error| unavailable("live collabs", &error))?;
        Ok(formatter::live_page(&snapshot, &collabs))
    }

    async fn upcoming_view(&self, channels: &[String]) -> Result<StreamPageView, StatusCode> {
        let mut raw = self
            .streams
            .upcoming_streams(UPCOMING_HOURS)
            .await
            .map_err(|error| unavailable("upcoming", &error))?;
        let names_for = if channels.is_empty() {
            unique_channel_ids(&raw)
        } else {
            let wanted: HashSet<&str> = channels.iter().map(String::as_str).collect();
            raw.retain(|stream| wanted.contains(stream.channel_id.as_str()));
            channels.to_vec()
        };
        let videos = collab_videos(&raw);
        let (names, collabs) = tokio::join!(
            self.lookup.member_display_names(&names_for),
            self.collabs.display_names(&videos),
        );
        let names = names.map_err(|error| unavailable("upcoming names", &error))?;
        let collabs = collabs.map_err(|error| unavailable("upcoming collabs", &error))?;
        let subject = match channels {
            [only] => names.get(only).map_or("", String::as_str),
            _ => "",
        };
        Ok(formatter::upcoming_page(
            subject,
            &to_formatter_streams(&raw, &names, &collabs),
            i64::from(UPCOMING_HOURS),
            OffsetDateTime::now_utc(),
        ))
    }

    async fn schedule_view(
        &self,
        channel_id: &str,
        days: i64,
    ) -> Result<StreamPageView, StatusCode> {
        let member = self
            .lookup
            .member_by_channel_id(channel_id)
            .await
            .map_err(|error| unavailable("schedule member", &error))?
            .ok_or(StatusCode::NOT_FOUND)?;
        let raw = self
            .streams
            .channel_schedule(channel_id, schedule_hours(days), true)
            .await
            .map_err(|error| unavailable("schedule", &error))?;
        let collabs = self
            .collabs
            .display_names(&collab_videos(&raw))
            .await
            .map_err(|error| unavailable("schedule collabs", &error))?;
        let name = matcher::display_name(&member);
        let names = HashMap::from([(channel_id.to_owned(), name.to_owned())]);
        Ok(formatter::schedule_page(
            name,
            &to_formatter_streams(&raw, &names, &collabs),
            days,
            OffsetDateTime::now_utc(),
        ))
    }

    async fn picked_view(&self, video_ids: &[String]) -> Result<StreamPageView, StatusCode> {
        let request = livequery::Request {
            scope: Scope::All,
            limit: livequery::MAX_ITEMS,
        };
        let (snapshot, upcoming) = tokio::join!(
            self.live.query(&request),
            self.streams.upcoming_streams(UPCOMING_HOURS),
        );
        let mut snapshot = snapshot.map_err(|error| unavailable("picked live", &error))?;
        let mut upcoming = upcoming.map_err(|error| unavailable("picked upcoming", &error))?;
        let wanted: HashSet<&str> = video_ids.iter().map(String::as_str).collect();
        snapshot
            .items
            .retain(|item| wanted.contains(item.video_id.as_str()));
        upcoming.retain(|stream| wanted.contains(stream.id.as_str()));
        let mut videos = live_collab_videos(&snapshot.items);
        videos.extend(collab_videos(&upcoming));
        let channels = unique_channel_ids(&upcoming);
        let (names, collabs) = tokio::join!(
            self.lookup.member_display_names(&channels),
            self.collabs.display_names(&videos),
        );
        let names = names.map_err(|error| unavailable("picked names", &error))?;
        let collabs = collabs.map_err(|error| unavailable("picked collabs", &error))?;
        let mut streams = formatter::live_streams(&snapshot, &collabs);
        streams.extend(to_formatter_streams(&upcoming, &names, &collabs));
        Ok(formatter::picked_page(
            video_ids,
            &streams,
            OffsetDateTime::now_utc(),
        ))
    }
}

fn unavailable(lookup: &'static str, error: &dyn Display) -> StatusCode {
    tracing::warn!(lookup, error = %error, "stream page lookup failed");
    StatusCode::SERVICE_UNAVAILABLE
}

pub fn render_page(view: &StreamPageView, reload: &str) -> String {
    let mut html = String::with_capacity(2048 + view.rows.len() * 640);
    let dot = if view.live {
        "<span class=\"dot\" aria-hidden=\"true\"></span>"
    } else {
        ""
    };
    let _ = write!(
        html,
        "<!doctype html><html lang=\"ko\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1,viewport-fit=cover\">\
<meta name=\"robots\" content=\"noindex\"><meta name=\"color-scheme\" content=\"light dark\">\
<title>{heading} {count}{unit} · 홀로봇</title><style>{PAGE_STYLE}</style></head><body>\
<header class=\"top\"><div class=\"wrap\"><div class=\"head\"><p class=\"brand\">홀로봇</p>\
<h1>{dot}{heading} <em>{count}</em>{unit}</h1>\
<p class=\"meta\">{updated} 기준 (KST)</p></div><a class=\"reload\" href=\"{reload}\">새로고침</a></div></header>\
<main class=\"wrap\">",
        heading = escape(&view.heading),
        count = escape(&view.count),
        unit = view.unit,
        updated = escape(&view.updated_at),
        reload = escape(reload),
    );
    if view.rows.is_empty() {
        let _ = write!(html, "<p class=\"empty\">{}</p>", view.empty);
    } else {
        html.push_str("<ul class=\"grid\">");
        for row in &view.rows {
            push_row(&mut html, row);
        }
        html.push_str("</ul>");
    }
    html.push_str("</main></body></html>");
    html
}

fn push_row(html: &mut String, row: &StreamRow) {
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
    let badge = if row.live {
        "<span class=\"badge\">LIVE</span>"
    } else {
        "<span class=\"badge soon\">예정</span>"
    };
    let _ = write!(
        html,
        "<li>{open}<span class=\"thumb\"><img src=\"{}\" alt=\"\" loading=\"lazy\" width=\"320\" height=\"180\">{badge}",
        escape(&row.thumbnail)
    );
    if !row.when.is_empty() {
        let _ = write!(html, "<span class=\"when\">{}</span>", escape(&row.when));
    }
    let _ = write!(
        html,
        "</span><span class=\"body\"><strong class=\"name\">{}</strong>",
        escape(&row.name)
    );
    if !row.note.is_empty() {
        let _ = write!(html, "<span class=\"note\">{}</span>", escape(&row.note));
    }
    let _ = write!(html, "<span class=\"title\">{}</span>", escape(&row.title));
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
