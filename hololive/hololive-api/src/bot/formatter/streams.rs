use std::collections::HashMap;
use std::hash::BuildHasher;

use hololive_shared::template::{self as view, TemplateKey};
use hololive_shared::{mekparkhost, messagestrings};
use time::{Duration, OffsetDateTime};

use super::text;
use super::{Reply, count};
use crate::bot::handlers::{ListEntry, ListReply};
use crate::bot::livequery::{Snapshot, Status};
use crate::officialidentity;
use crate::templateview;

const DISPLAY_LIMIT: usize = 100;
const TITLE_MAX_CHARS: usize = 100;
const HOLOLIVE_ORG: &str = "Hololive";
const WATCH_URL: &str = "https://youtube.com/watch?v=";
const THUMBNAIL_URL: &str = "https://i.ytimg.com/vi/";
pub const LIVE_PAGE_PATH: &str = "/live";
const LIVE_LIST_LIMIT: usize = 5;
const LIVE_LIST_TITLE: &str = "방송 중";
const UPCOMING_LIST_TITLE: &str = "예정 방송";
const SCHEDULE_LIST_TITLE: &str = "일정";
const LIVE_UNAVAILABLE: &str = "현재 방송 상태를 확인할 수 없습니다.";
const LIVE_TRUNCATED: &str = "표시 한도를 초과한 방송이 있습니다.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stream {
    pub id: String,
    pub channel_id: String,
    pub channel_name: String,
    pub title: String,
    pub link: String,
    pub is_live: bool,
    pub start_scheduled: Option<OffsetDateTime>,
    pub start_actual: Option<OffsetDateTime>,
    pub org: String,
    pub collabo_talent_names: Vec<String>,
}

impl Stream {
    pub fn url(&self) -> String {
        if self.link.is_empty() {
            format!("{WATCH_URL}{}", self.id)
        } else {
            self.link.clone()
        }
    }

    fn collab_members(&self) -> String {
        officialidentity::format(&self.collabo_talent_names)
    }
}

pub(super) fn limited(streams: &[Stream]) -> &[Stream] {
    &streams[..streams.len().min(DISPLAY_LIMIT)]
}

fn truncate_title(title: &str) -> String {
    text::truncate(
        &text::collapse(&text::without_zero_width(title)),
        TITLE_MAX_CHARS,
    )
}

fn live_elapsed(started_at: Option<OffsetDateTime>, as_of: OffsetDateTime) -> String {
    match started_at {
        Some(started_at) if started_at <= as_of => {
            let elapsed = as_of - started_at;
            if elapsed < Duration::MINUTE {
                "방금 시작".to_owned()
            } else {
                format!("{}째", text::duration(elapsed))
            }
        }
        _ => String::new(),
    }
}

fn insert_head_notice(text: &str, notice: &str) -> String {
    text.split_once('\n').map_or_else(
        || format!("{text}\n{notice}"),
        |(head, rest)| format!("{head}\n{notice}\n{rest}"),
    )
}

impl Reply<'_> {
    fn stream_org(self, org: &str) -> String {
        if org.is_empty() || org == HOLOLIVE_ORG {
            return String::new();
        }
        self.formatter
            .strings
            .lookup(messagestrings::NAMESPACE_ORG, org)
            .unwrap_or(org)
            .to_owned()
    }

    fn channel_name(self, stream: &Stream) -> String {
        let name =
            mekparkhost::display_name(&stream.channel_id, &stream.title, &stream.channel_name);
        let org = self.stream_org(&stream.org);
        if org.is_empty() {
            name
        } else {
            format!("[{org}] {name}")
        }
    }

    fn time_info(self, stream: &Stream) -> String {
        let strings = &self.formatter.strings;
        let Some(scheduled) = stream.start_scheduled else {
            return strings.text(messagestrings::MISC_TIME_UNKNOWN).to_owned();
        };
        let when = text::month_day_time(scheduled);
        let minutes = if scheduled < self.now {
            -1
        } else {
            (scheduled - self.now).whole_minutes()
        };
        if minutes <= 0 {
            return when;
        }
        let (hours, rest) = (minutes / 60, minutes % 60);
        if hours > 24 {
            text::format_stream_time(
                strings.text(messagestrings::TIME_FMT_STREAM_TIME_DAYS),
                &when,
                &[hours / 24],
            )
        } else if hours > 0 {
            text::format_stream_time(
                strings.text(messagestrings::TIME_FMT_STREAM_TIME_HOURS_MINUTES),
                &when,
                &[hours, rest],
            )
        } else {
            text::format_stream_time(
                strings.text(messagestrings::TIME_FMT_STREAM_TIME_MINUTES),
                &when,
                &[rest],
            )
        }
    }

    fn live_view(self, stream: &Stream, as_of: OffsetDateTime) -> view::LiveStream {
        view::LiveStream {
            channel_name: self.channel_name(stream),
            title: truncate_title(&stream.title),
            url: stream.url(),
            elapsed: live_elapsed(stream.start_actual, as_of),
            collab_members: stream.collab_members(),
        }
    }

    fn schedule_entry(self, stream: &Stream) -> view::ScheduleEntry {
        let label = mekparkhost::identify(&stream.channel_id, &stream.title).label();
        let title = if label.is_empty() {
            stream.title.clone()
        } else {
            format!("{label} · {}", stream.title)
        };
        view::ScheduleEntry {
            is_live: stream.is_live,
            title: truncate_title(&title),
            time_info: if stream.is_live {
                String::new()
            } else {
                self.time_info(stream)
            },
            url: stream.url(),
            collab_members: stream.collab_members(),
        }
    }

    pub(super) fn schedule_entries(self, streams: &[Stream]) -> Vec<view::ScheduleEntry> {
        limited(streams)
            .iter()
            .map(|stream| self.schedule_entry(stream))
            .collect()
    }

    pub async fn upcoming_streams(self, streams: &[Stream], hours: i64) -> String {
        let views: Vec<view::UpcomingStream> = limited(streams)
            .iter()
            .map(|stream| view::UpcomingStream {
                channel_name: self.channel_name(stream),
                title: truncate_title(&stream.title),
                time_info: self.time_info(stream),
                url: stream.url(),
                collab_members: stream.collab_members(),
            })
            .collect();
        let fold = templateview::should_fold_items(views.len());
        let context = view::UpcomingStreams {
            count: count(streams.len()),
            hours,
            streams: views,
        };
        self.render_response(TemplateKey::CmdUpcomingStreams, &context, fold)
            .await
    }

    pub async fn channel_schedule(
        self,
        channel_name: &str,
        streams: &[Stream],
        days: i64,
    ) -> String {
        let entries = self.schedule_entries(streams);
        let fold = !channel_name.is_empty() && templateview::should_fold_items(entries.len());
        let context = view::ChannelSchedule {
            channel_name: channel_name.to_owned(),
            days,
            count: count(streams.len()),
            streams: entries,
        };
        self.render_response(TemplateKey::CmdChannelSchedule, &context, fold)
            .await
    }

    pub async fn member_not_live(self, member_name: &str) -> String {
        let context = view::MemberLookup {
            member_name: member_name.to_owned(),
        };
        self.render_or_failure(TemplateKey::CmdMemberNotLive, &context)
            .await
    }

    pub async fn member_no_upcoming(self, member_name: &str, hours: i64) -> String {
        let context = view::MemberNoUpcoming {
            member_name: member_name.to_owned(),
            hours,
        };
        self.render_or_failure(TemplateKey::CmdMemberNoUpcoming, &context)
            .await
    }

    pub async fn live_query(
        self,
        snapshot: &Snapshot,
        member_name: &str,
        collab_members: &HashMap<String, Vec<String>>,
    ) -> String {
        if snapshot.items.is_empty() {
            if snapshot.status != Status::Complete {
                return LIVE_UNAVAILABLE.to_owned();
            }
            if !member_name.is_empty() {
                return self.member_not_live(member_name).await;
            }
        }
        let streams = live_streams(snapshot, collab_members);
        let shown = limited(&streams);
        let context = view::LiveStreams {
            count: count(streams.len()),
            streams: shown
                .iter()
                .map(|stream| self.live_view(stream, snapshot.as_of))
                .collect(),
        };
        let Ok(mut rendered) = self.render(TemplateKey::CmdLiveStreams, &context).await else {
            return self.formatter.render_failure_text();
        };
        if snapshot.truncated {
            rendered = insert_head_notice(&rendered, LIVE_TRUNCATED);
        }
        self.fold(rendered, templateview::should_fold_items(shown.len()))
    }

    pub fn upcoming_list(
        self,
        streams: &[Stream],
        hours: i64,
        capacity: usize,
    ) -> Option<ListReply> {
        let shown = &streams[..streams.len().min(capacity)];
        fits_list(streams.len(), capacity).then(|| ListReply {
            title: format!(
                "{UPCOMING_LIST_TITLE} {}개 · {hours}시간 이내",
                shown_count(shown.len(), streams.len(), false)
            ),
            more_path: None,
            entries: shown
                .iter()
                .map(|stream| list_entry(stream, stream_name(stream), self.time_info(stream)))
                .collect(),
        })
    }

    pub fn schedule_list(
        self,
        channel_name: &str,
        streams: &[Stream],
        capacity: usize,
    ) -> Option<ListReply> {
        let shown = &streams[..streams.len().min(capacity)];
        fits_list(streams.len(), capacity).then(|| ListReply {
            title: format!(
                "{channel_name} {SCHEDULE_LIST_TITLE} {}개",
                shown_count(shown.len(), streams.len(), false)
            ),
            more_path: None,
            entries: shown
                .iter()
                .map(|stream| {
                    let when = if stream.is_live {
                        LIVE_LIST_TITLE.to_owned()
                    } else {
                        self.time_info(stream)
                    };
                    list_entry(stream, when, String::new())
                })
                .collect(),
        })
    }
}

pub fn live_list<S: BuildHasher>(
    snapshot: &Snapshot,
    collab_members: &HashMap<String, Vec<String>, S>,
    capacity: usize,
) -> Option<ListReply> {
    if !fits_list(snapshot.items.len(), capacity) {
        return None;
    }
    let streams = live_streams(snapshot, collab_members);
    let shown = &streams[..streams.len().min(capacity.min(LIVE_LIST_LIMIT))];
    let count = shown_count(
        channel_count(shown),
        channel_count(&streams),
        snapshot.truncated,
    );
    let more = shown.len() < streams.len() || snapshot.truncated;
    Some(ListReply {
        title: format!("{LIVE_LIST_TITLE} {count}명"),
        more_path: more.then_some(LIVE_PAGE_PATH),
        entries: shown
            .iter()
            .map(|stream| {
                list_entry(
                    stream,
                    stream_name(stream),
                    live_elapsed(stream.start_actual, snapshot.as_of),
                )
            })
            .collect(),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LivePageView {
    pub members: String,
    pub updated_at: String,
    pub rows: Vec<LiveRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveRow {
    pub name: String,
    pub elapsed: String,
    pub collabs: String,
    pub title: String,
    pub thumbnail: String,
    pub link: String,
}

pub fn live_page<S: BuildHasher>(
    snapshot: &Snapshot,
    collab_members: &HashMap<String, Vec<String>, S>,
) -> LivePageView {
    let streams = live_streams(snapshot, collab_members);
    let members = channel_count(&streams);
    LivePageView {
        members: if snapshot.truncated {
            format!("{members}+")
        } else {
            members.to_string()
        },
        updated_at: text::clock(snapshot.as_of),
        rows: streams
            .iter()
            .map(|stream| LiveRow {
                name: stream_name(stream),
                elapsed: live_elapsed(stream.start_actual, snapshot.as_of),
                collabs: stream.collab_members(),
                title: truncate_title(&without_brackets(&stream.title)),
                thumbnail: thumbnail_url(stream),
                link: stream.url(),
            })
            .collect(),
    }
}

fn thumbnail_url(stream: &Stream) -> String {
    format!("{THUMBNAIL_URL}{}/mqdefault.jpg", stream.id)
}

fn channel_count(streams: &[Stream]) -> usize {
    streams
        .iter()
        .map(|stream| stream.channel_id.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len()
}

fn shown_count(shown: usize, total: usize, more: bool) -> String {
    let more = if more { "+" } else { "" };
    if shown == total && more.is_empty() {
        total.to_string()
    } else {
        format!("{shown}/{total}{more}")
    }
}

const fn fits_list(len: usize, capacity: usize) -> bool {
    len > 0 && capacity > 0
}

fn stream_name(stream: &Stream) -> String {
    let name = mekparkhost::display_name(&stream.channel_id, &stream.title, &stream.channel_name);
    text::collapse(&text::without_zero_width(&name))
}

fn list_entry(stream: &Stream, title: String, lead: String) -> ListEntry {
    let collabs = stream.collab_members();
    let parts = [
        lead,
        if collabs.is_empty() {
            collabs
        } else {
            format!("콜라보 {collabs}")
        },
        truncate_title(&without_brackets(&stream.title)),
    ];
    ListEntry {
        title,
        description: parts
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · "),
        image_url: thumbnail_url(stream),
        link: stream.url(),
    }
}

fn without_brackets(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut depth = 0_usize;
    for ch in title.chars() {
        match ch {
            '【' => depth += 1,
            '】' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    if out.trim().is_empty() {
        title.to_owned()
    } else {
        out
    }
}

fn live_streams<S: BuildHasher>(
    snapshot: &Snapshot,
    collab_members: &HashMap<String, Vec<String>, S>,
) -> Vec<Stream> {
    snapshot
        .items
        .iter()
        .map(|item| Stream {
            id: item.video_id.clone(),
            channel_id: item.channel_id.clone(),
            channel_name: item.channel_name.clone(),
            title: item.title.clone(),
            is_live: true,
            start_actual: item.started_at,
            org: item.org.clone(),
            collabo_talent_names: collab_members
                .get(&item.video_id)
                .cloned()
                .unwrap_or_default(),
            ..Stream::default()
        })
        .collect()
}
