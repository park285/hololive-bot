use std::collections::HashMap;
use std::hash::BuildHasher;

use hololive_api_shared::officialidentity;
use hololive_shared::kakaotext::without_brackets;
use hololive_shared::mekparkhost;
use hololive_store::messagestrings;
use hololive_store::template::{self as view, TemplateKey};
use time::{Duration, OffsetDateTime};

use super::text;
use super::{Reply, count};
use crate::livequery::{Snapshot, Status};
use crate::templateview;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListReply {
    pub title: String,
    pub entries: Vec<ListEntry>,
    pub more_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListSpace {
    pub capacity: usize,
    pub more_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListEntry {
    pub title: String,
    pub description: String,
    pub image_url: String,
    pub link: String,
}

const DISPLAY_LIMIT: usize = 100;
const TITLE_MAX_CHARS: usize = 100;
const HOLOLIVE_ORG: &str = "Hololive";
const WATCH_URL: &str = "https://youtube.com/watch?v=";
const THUMBNAIL_URL: &str = "https://i.ytimg.com/vi/";
pub const LIVE_PAGE_PATH: &str = "/live";
pub const UPCOMING_PAGE_PATH: &str = "/upcoming";
pub const SCHEDULE_PAGE_PATH: &str = "/schedule";
pub const PAGE_CHANNEL_PARAM: &str = "ch";
pub const PAGE_DAYS_PARAM: &str = "days";
pub const MAX_PAGE_CHANNELS: usize = 16;
const MAX_PAGE_CHANNEL_ID_LEN: usize = 64;
const LIST_LIMIT: usize = 5;
const LIVE_LIST_TITLE: &str = "방송 중";
const UPCOMING_LIST_TITLE: &str = "예정 방송";
const SCHEDULE_LIST_TITLE: &str = "일정";
const LIVE_UNAVAILABLE: &str = "현재 방송 상태를 확인할 수 없습니다.";
const LIVE_TRUNCATED: &str = "표시 한도를 초과한 방송이 있습니다.";
const LIVE_PAGE_HEADING: &str = "지금 방송 중";
const NO_LIVE: &str = "현재 방송 중인 멤버가 없습니다.";
const NO_UPCOMING: &str = "예정된 방송이 없습니다.";
const NO_SCHEDULE: &str = "예정된 일정이 없습니다.";
const TIME_UNKNOWN: &str = "시간 미정";
const STARTING_SOON: &str = "곧 시작";
const PICKED_PAGE_HEADING: &str = "알림 방송";
const NO_PICKED: &str = "알림 방송이 끝났거나 아직 방송 정보가 없습니다.";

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
    text::truncate(text::clean_title(title), TITLE_MAX_CHARS)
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
            truncate_title(&stream.title)
        } else {
            truncate_title(&format!("{label} · {}", stream.title))
        };
        view::ScheduleEntry {
            is_live: stream.is_live,
            title,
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
        let context = view::LiveStreams {
            count: count(snapshot.items.len()),
            streams: snapshot
                .items
                .iter()
                .take(DISPLAY_LIMIT)
                .map(|item| self.live_view(&live_stream(item, collab_members), snapshot.as_of))
                .collect(),
        };
        let Ok(mut rendered) = self.render(TemplateKey::CmdLiveStreams, &context).await else {
            return self.formatter.render_failure_text();
        };
        if snapshot.truncated {
            rendered = insert_head_notice(&rendered, LIVE_TRUNCATED);
        }
        self.fold(
            rendered,
            templateview::should_fold_items(context.streams.len()),
        )
    }

    pub fn upcoming_list(
        self,
        streams: &[Stream],
        hours: i64,
        space: ListSpace,
    ) -> Option<ListReply> {
        let shown = list_window(streams, space.capacity);
        fits_list(streams.len(), space.capacity).then(|| ListReply {
            title: format!(
                "{UPCOMING_LIST_TITLE} {}개 · {hours}시간 이내",
                streams.len()
            ),
            more_path: space.more_path.filter(|_| shown.len() < streams.len()),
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
        space: ListSpace,
    ) -> Option<ListReply> {
        let shown = list_window(streams, space.capacity);
        fits_list(streams.len(), space.capacity).then(|| ListReply {
            title: format!("{channel_name} {SCHEDULE_LIST_TITLE} {}개", streams.len()),
            more_path: space.more_path.filter(|_| shown.len() < streams.len()),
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
    let shown = list_window(&snapshot.items, capacity);
    let more = shown.len() < snapshot.items.len() || snapshot.truncated;
    Some(ListReply {
        title: format!("{LIVE_LIST_TITLE} {}명", member_count(snapshot)),
        more_path: more.then(|| LIVE_PAGE_PATH.to_owned()),
        entries: shown
            .iter()
            .map(|item| {
                let stream = live_stream(item, collab_members);
                list_entry(
                    &stream,
                    stream_name(&stream),
                    live_elapsed(stream.start_actual, snapshot.as_of),
                )
            })
            .collect(),
    })
}

pub fn is_page_channel_id(id: &str) -> bool {
    (1..=MAX_PAGE_CHANNEL_ID_LEN).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub fn upcoming_page_path(channel_ids: &[String]) -> Option<String> {
    if channel_ids.len() > MAX_PAGE_CHANNELS || !channel_ids.iter().all(|id| is_page_channel_id(id))
    {
        return None;
    }
    let mut path = UPCOMING_PAGE_PATH.to_owned();
    for (index, id) in channel_ids.iter().enumerate() {
        path.push(if index == 0 { '?' } else { '&' });
        path.push_str(PAGE_CHANNEL_PARAM);
        path.push('=');
        path.push_str(id);
    }
    Some(path)
}

pub fn schedule_page_path(channel_id: &str, days: i64) -> Option<String> {
    is_page_channel_id(channel_id).then(|| {
        format!("{SCHEDULE_PAGE_PATH}?{PAGE_CHANNEL_PARAM}={channel_id}&{PAGE_DAYS_PARAM}={days}")
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamPageView {
    pub heading: String,
    pub count: String,
    pub unit: &'static str,
    pub live: bool,
    pub empty: &'static str,
    pub updated_at: String,
    pub rows: Vec<StreamRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamRow {
    pub name: String,
    pub live: bool,
    pub when: String,
    pub note: String,
    pub collabs: String,
    pub title: String,
    pub thumbnail: String,
    pub link: String,
}

pub fn live_page<S: BuildHasher>(
    snapshot: &Snapshot,
    collab_members: &HashMap<String, Vec<String>, S>,
) -> StreamPageView {
    let streams = live_streams(snapshot, collab_members);
    StreamPageView {
        heading: LIVE_PAGE_HEADING.to_owned(),
        count: member_count(snapshot),
        unit: "명",
        live: true,
        empty: if snapshot.status == Status::Complete {
            NO_LIVE
        } else {
            LIVE_UNAVAILABLE
        },
        updated_at: text::clock(snapshot.as_of),
        rows: page_rows(&streams, snapshot.as_of),
    }
}

pub fn upcoming_page(
    subject: &str,
    streams: &[Stream],
    hours: i64,
    now: OffsetDateTime,
) -> StreamPageView {
    let span = format!("{hours}시간 내 {UPCOMING_LIST_TITLE}");
    StreamPageView {
        heading: if subject.is_empty() {
            span
        } else {
            format!("{subject} {span}")
        },
        count: streams.len().to_string(),
        unit: "개",
        live: false,
        empty: NO_UPCOMING,
        updated_at: text::clock(now),
        rows: page_rows(streams, now),
    }
}

pub fn schedule_page(
    subject: &str,
    streams: &[Stream],
    days: i64,
    now: OffsetDateTime,
) -> StreamPageView {
    StreamPageView {
        heading: format!("{subject} {days}일 {SCHEDULE_LIST_TITLE}"),
        count: streams.len().to_string(),
        unit: "개",
        live: false,
        empty: NO_SCHEDULE,
        updated_at: text::clock(now),
        rows: page_rows(streams, now),
    }
}

pub fn picked_page(
    video_ids: &[String],
    streams: &[Stream],
    now: OffsetDateTime,
) -> StreamPageView {
    let picked: Vec<&Stream> = video_ids
        .iter()
        .filter_map(|id| streams.iter().find(|stream| stream.id == *id))
        .collect();
    StreamPageView {
        heading: PICKED_PAGE_HEADING.to_owned(),
        count: picked.len().to_string(),
        unit: "개",
        live: !picked.is_empty() && picked.iter().all(|stream| stream.is_live),
        empty: NO_PICKED,
        updated_at: text::clock(now),
        rows: page_rows(picked, now),
    }
}

fn page_rows<'a>(
    streams: impl IntoIterator<Item = &'a Stream>,
    now: OffsetDateTime,
) -> Vec<StreamRow> {
    streams
        .into_iter()
        .map(|stream| {
            let (when, note) = if stream.is_live {
                (live_elapsed(stream.start_actual, now), String::new())
            } else {
                stream.start_scheduled.map_or_else(
                    || (TIME_UNKNOWN.to_owned(), String::new()),
                    |at| (text::month_day_time(at), starts_in(at, now)),
                )
            };
            StreamRow {
                name: stream_name(stream),
                live: stream.is_live,
                when,
                note,
                collabs: stream.collab_members(),
                title: truncate_title(&without_brackets(&stream.title)),
                thumbnail: thumbnail_url(stream),
                link: stream.url(),
            }
        })
        .collect()
}

fn starts_in(at: OffsetDateTime, now: OffsetDateTime) -> String {
    if at <= now {
        String::new()
    } else if at - now < Duration::MINUTE {
        STARTING_SOON.to_owned()
    } else {
        format!("{} 후 시작", text::duration(at - now))
    }
}

fn thumbnail_url(stream: &Stream) -> String {
    format!("{THUMBNAIL_URL}{}/mqdefault.jpg", stream.id)
}

fn member_count(snapshot: &Snapshot) -> String {
    let members = snapshot
        .items
        .iter()
        .map(|item| item.channel_id.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len();
    if snapshot.truncated {
        format!("{members}+")
    } else {
        members.to_string()
    }
}

fn list_window<T>(streams: &[T], capacity: usize) -> &[T] {
    &streams[..streams.len().min(capacity.min(LIST_LIMIT))]
}

const fn fits_list(len: usize, capacity: usize) -> bool {
    len > 0 && capacity > 0
}

fn stream_name(stream: &Stream) -> String {
    let name = mekparkhost::display_name(&stream.channel_id, &stream.title, &stream.channel_name);
    text::clean_title(&name)
}

fn list_entry(stream: &Stream, title: String, lead: String) -> ListEntry {
    let collabs = stream.collab_members();
    let mut description = lead;
    let note = truncate_title(&without_brackets(&stream.title));
    for (prefix, part) in [("콜라보 ", collabs), ("", note)] {
        if !part.is_empty() {
            if !description.is_empty() {
                description.push_str(" · ");
            }
            description.push_str(prefix);
            description.push_str(&part);
        }
    }
    ListEntry {
        title,
        description,
        image_url: thumbnail_url(stream),
        link: stream.url(),
    }
}

pub fn live_streams<S: BuildHasher>(
    snapshot: &Snapshot,
    collab_members: &HashMap<String, Vec<String>, S>,
) -> Vec<Stream> {
    snapshot
        .items
        .iter()
        .map(|item| live_stream(item, collab_members))
        .collect()
}

fn live_stream<S: BuildHasher>(
    item: &crate::livequery::Item,
    collab_members: &HashMap<String, Vec<String>, S>,
) -> Stream {
    Stream {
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
    }
}
